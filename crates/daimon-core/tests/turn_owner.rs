//! #1633: a turn under way when the core or its worker goes away belongs to
//! the worker that runs it. The next core asks it to stop, and says it
//! stopped only when its session is open again or its outcome is known.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::CoreConfig;
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, Descriptor, Holder, IdentityCheck, ProbeResult, RecoveredTurn,
    Request,
};
use daimon_core::ids::{HarnessName, OriginalId, SessionId, TurnId};
use daimon_core::model::{InterruptCause, Spend, Surface, TurnResult};

/// A core that starts again with a turn of the one before under way.
fn restarted(dir: &tempfile::TempDir, later: u64) -> (Sim, SessionId, TurnId, OriginalId) {
    restarted_with(dir, later, &config())
}

fn restarted_with(
    dir: &tempfile::TempDir,
    later: u64,
    config: &CoreConfig,
) -> (Sim, SessionId, TurnId, OriginalId) {
    let path = dir.path().join("core.sqlite");
    let store = daimon_core::Store::open(&path).unwrap();
    let mut s = Sim::with(config.clone(), store, caps());
    let sid = s.conversation("c1", "x");
    let original = s.say("c1", "Work");
    let (turn, _) = s.start(&sid);
    let now = s.now + later;
    drop(s);
    let s = Sim::reopen(&path, config.clone(), caps(), now);
    (s, sid, turn, original)
}

fn stop(s: &mut Sim) {
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
}

fn stop_state(s: &Sim) -> Option<String> {
    s.obs().conversations[0].stop_state.clone()
}

fn up(s: &mut Sim, sid: &SessionId) {
    let descriptor = Descriptor {
        contract: CONTRACT_VERSION,
        harness: "x".into(),
        version: "v1".into(),
        profile: "sim".into(),
        capabilities: caps(),
    };
    s.event(sid, AdapterEvent::Descriptor { descriptor });
    assert!(s.take_open(sid));
}

fn opened(s: &mut Sim, sid: &SessionId, turn: &TurnId, outcome: Option<TurnResult>) {
    s.event(
        sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: vec![RecoveredTurn {
                turn: turn.clone(),
                attempts: Vec::new(),
                outcome,
                stopped_early: None,
                given: None,
            }],
        },
    );
}

fn asked(s: &mut Sim, sid: &SessionId) -> bool {
    s.take_request(sid, |r| matches!(r, Request::Interrupt { .. }))
        .is_some()
}

#[test]
fn a_stop_after_a_crash_is_confirmed_by_the_next_open_only() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid, turn, original) = restarted(&dir, 0);
    stop(&mut s);
    assert!(!asked(&mut s, &sid), "there is no worker to ask yet");
    up(&mut s, &sid);
    assert!(asked(&mut s, &sid), "the new worker passes the stop on");
    // Neither the grace nor the end of the new worker says anything of the
    // writer that has the turn.
    s.advance(5_000);
    assert!(s.ended.is_empty());
    s.exit(&sid);
    assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
    up(&mut s, &sid);
    assert!(asked(&mut s, &sid));
    assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
    opened(&mut s, &sid, &turn, None);
    assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
    assert_eq!(s.outcome_of(&original), "interrupted");
}

#[test]
fn a_stop_reaches_a_worker_that_already_waits() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid, turn, original) = restarted(&dir, 0);
    up(&mut s, &sid);
    assert!(!asked(&mut s, &sid));
    stop(&mut s);
    assert!(asked(&mut s, &sid));
    assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
    // The session does not open, and the worker knows the writer is gone.
    let reason = "no such session".to_string();
    s.event(
        &sid,
        AdapterEvent::OpenFailed {
            holder: None,
            gone: false,
            reason,
            ended: false,
            account: false,
            waits: true,
        },
    );
    assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
    let ended = TurnResult::interrupted(InterruptCause::WorkerEnded);
    s.outcome(&sid, &turn, ended);
    assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
    assert_eq!(s.outcome_of(&original), "interrupted");
}

/// #1893: a worker that said why its session does not open waits for that to
/// end, and opens it itself; what was written meanwhile is served then.
#[test]
fn a_worker_opens_the_session_it_could_not_open_before() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.exit(&sid);
    up(&mut s, &sid);
    let reason = "a process may still write it".to_string();
    let ended = false;
    s.event(
        &sid,
        AdapterEvent::OpenFailed {
            holder: None,
            reason,
            ended,
            account: false,
            gone: false,
            waits: true,
        },
    );
    let waits = s.say("c1", "Waits");
    let work = |s: &mut Sim| s.take_request(&sid, |r| matches!(r, Request::Prepare { .. }));
    assert!(
        work(&mut s).is_none(),
        "sent to a session that did not open"
    );
    let native_session = format!("native-{sid}");
    let identity = "b@e".to_string();
    s.event(
        &sid,
        AdapterEvent::Opened {
            native_session,
            identity: IdentityCheck::Attestation { identity },
            recovered: Vec::new(),
        },
    );
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "Done");
    assert_eq!(s.outcome_of(&waits), "settled");
}

/// #2080: a process of an earlier session has it, and nothing here ends it.
/// The person is told once, in plain words, and whoever keeps the host sees
/// which process it is.
#[test]
fn a_person_is_told_once_that_an_earlier_session_has_theirs() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.exit(&sid);
    let waits = s.say("c1", "Hello?");
    let by = Holder {
        pid: 4242,
        start: 99,
        stopped: true,
        session: Some(sid.clone()),
        unwritten: None,
    };
    let fails = |s: &mut Sim| {
        up(s, &sid);
        s.event(
            &sid,
            AdapterEvent::OpenFailed {
                reason: "process 4242 (start 99) may still write it".into(),
                ended: false,
                account: false,
                gone: false,
                waits: true,
                holder: Some(by.clone()),
            },
        );
    };
    let notices = |s: &Sim| -> Vec<String> {
        let all = s.core.pending_deliveries(Surface::Telegram);
        all.iter().map(|d| d.text.clone()).collect()
    };
    fails(&mut s);
    assert!(notices(&s).is_empty(), "told at the first try");
    for _ in 0..3 {
        let ended = s.ended.len();
        while s.ended.len() == ended {
            s.advance(60_000);
        }
        s.exit(&sid);
        fails(&mut s);
    }
    let told = notices(&s);
    assert_eq!(told.len(), 1, "{told:?}");
    for words in ["(proceso 4242)", "(process 4242)", "somebody must end it"] {
        assert!(told[0].contains(words), "{told:?}");
    }
    for inside in ["/", "start", "stopped", "end-leftover", sid.as_str()] {
        assert!(!told[0].contains(inside), "{inside}: {told:?}");
    }
    assert!(told[0].contains("It is not known") && !told[0].contains("Nothing is lost"));
    let held = |s: &Sim| s.obs().conversations[0].held_by.clone();
    assert_eq!(held(&s), Some(by.clone()));
    s.event(
        &sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: Vec::new(),
        },
    );
    assert_eq!(held(&s), None);
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "Done");
    assert_eq!(s.outcome_of(&waits), "settled");
}

/// Told to end a process, the person is told once more when its end turns out to
/// lose an answer: not at each report. That is known of it from then on, also
/// where nobody hears of it any more and the core starts again.
#[test]
fn a_loss_known_after_the_notice_is_told_once_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), daimon_core::Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "x");
    s.say("c1", "Work");
    let says = |s: &mut Sim, pid: u32, unwritten: Option<bool>| {
        s.event(
            &sid,
            AdapterEvent::OpenFailed {
                reason: "a process may still write it".into(),
                ended: false,
                account: false,
                gone: false,
                waits: true,
                holder: Some(Holder {
                    pid,
                    start: 99,
                    stopped: false,
                    session: Some(sid.clone()),
                    unwritten,
                }),
            },
        );
        let all = s.core.pending_deliveries(Surface::Telegram);
        let of = |text: &str| all.iter().filter(|d| d.text.contains(text)).count();
        let known = s.obs().conversations[0].held_by.clone();
        (
            of("somebody must end it"),
            of("Ending it loses that answer"),
            known.and_then(|h| h.unwritten),
        )
    };
    let next = |s: &mut Sim| {
        let ended = s.ended.len();
        while s.ended.len() == ended {
            s.advance(60_000);
        }
        s.exit(&sid);
    };
    let opens = |s: &Sim| s.obs().conversations[0].failed_opens;
    let keeps = |pid| daimon_core::Store::keeps_unwritten(&path, pid, 99).unwrap();
    // The same worker that says it again is no other try.
    assert_eq!(says(&mut s, 42, None), (0, 0, None));
    assert_eq!((says(&mut s, 42, None), opens(&s)), ((0, 0, None), 1));
    next(&mut s);
    assert_eq!((says(&mut s, 42, None), opens(&s)), ((1, 0, None), 2));
    assert!(!keeps(42));
    for _ in 0..3 {
        assert_eq!(says(&mut s, 42, Some(true)), (1, 1, Some(true)));
        assert_eq!(says(&mut s, 42, None), (1, 1, Some(true)));
    }
    assert!(keeps(42) && !keeps(43) && opens(&s) == 2);
    let now = s.now + 1_000;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    assert_eq!(says(&mut s, 42, None), (1, 1, Some(true)));
    next(&mut s);
    assert_eq!(says(&mut s, 42, None), (1, 1, Some(true)));
    // Another process, another answer.
    assert_eq!(says(&mut s, 43, None), (1, 1, None));
    assert_eq!(says(&mut s, 43, Some(true)), (1, 2, Some(true)));
    // Its own word takes it back.
    assert_eq!(says(&mut s, 43, Some(false)), (1, 2, Some(false)));
    assert_eq!(says(&mut s, 43, None), (1, 2, None));
    assert!(!keeps(43) && keeps(42));
    // That a session opens, also a new one, is no word of the other's.
    next(&mut s);
    up(&mut s, &sid);
    let opens = AdapterEvent::Opened {
        native_session: format!("native-{sid}"),
        identity: IdentityCheck::Attestation {
            identity: "b@e".into(),
        },
        recovered: Vec::new(),
    };
    s.event(&sid, opens);
    assert!(s.obs().conversations[0].held_by.is_none() && keeps(42));
}

/// Under a Stop the worker that waits is not replaced: the person is told when
/// the next try would have been, once.
#[test]
fn a_person_who_stopped_it_is_told_too_who_has_the_session() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Work");
    let _ = s.start(&sid);
    s.exit(&sid);
    up(&mut s, &sid);
    stop(&mut s);
    let holder = Some(Holder {
        pid: 4242,
        start: 99,
        stopped: true,
        session: Some(sid.clone()),
        unwritten: None,
    });
    s.event(
        &sid,
        AdapterEvent::OpenFailed {
            reason: "process 4242 (start 99) may still write it".into(),
            ended: false,
            account: false,
            gone: false,
            waits: true,
            holder,
        },
    );
    let told = |s: &Sim| {
        let all = s.core.pending_deliveries(Surface::Telegram);
        let held = all.iter().filter(|d| d.text.contains("(process 4242)"));
        held.count()
    };
    assert_eq!(told(&s), 0);
    let ended = s.ended.len();
    for _ in 0..10 {
        s.advance(60_000);
    }
    assert_eq!((told(&s), s.ended.len()), (1, ended));
    assert_eq!(s.obs().conversations[0].failed_opens, 2);
    assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
}

/// A stop is confirmed when nothing of it can run, not when the session opens:
/// the worker that cannot open it says whether what ran before has ended.
#[test]
fn a_session_that_never_opens_again_can_be_left_after_a_stop() {
    for steered in [false, true] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "x");
        let lost = s.say("c1", "Work");
        let (turn, _) = s.start(&sid);
        let steer = steered.then(|| s.say("c1", "And this"));
        s.outcome(&sid, &turn, TurnResult::Uncertain);
        s.exit(&sid);
        let fails = |s: &mut Sim, ended| {
            up(s, &sid);
            let reason = "journal: damaged".to_string();
            s.event(
                &sid,
                AdapterEvent::OpenFailed {
                    holder: None,
                    reason,
                    ended,
                    account: false,
                    gone: false,
                    waits: false,
                },
            );
        };
        stop(&mut s);
        // It is not known yet that all the lost worker started has ended.
        fails(&mut s, false);
        assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
        let t = s.t();
        let resumed = s.core.resume(t, &c("c1")).map(|()| SessionId::new(""));
        let t = s.t();
        let other =
            s.core
                .select_harness(t, &c("c1"), HarnessName::new("beta"), Some(human()), None);
        for refused in [resumed, other] {
            let why = refused.unwrap_err().to_string();
            assert!(
                why.contains("the x worker that ran the last turn was lost"),
                "{why}"
            );
        }
        s.exit(&sid);
        fails(&mut s, true);
        assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
        let fresh = s.say("c1", "And now?");
        let t = s.t();
        s.core
            .select_harness(t, &c("c1"), HarnessName::new("beta"), Some(human()), None)
            .unwrap();
        let t = s.t();
        s.core.resume(t, &c("c1")).unwrap();
        s.drain();
        let next = s.obs().conversations[0].session.clone().unwrap();
        s.boot(&next);
        for _ in 0..2 {
            if s.outcome_of(&fresh) != "settled" {
                s.serve(&next, "served");
            }
        }
        assert_eq!(s.outcome_of(&fresh), "settled");
        assert_eq!(s.outcome_of(&lost), "uncertain");
        let told = s.obs().deliveries.into_iter().map(|d| d.text);
        let told: Vec<_> = told.collect();
        let of = |what: &str| told.iter().filter(|t| t.contains(what)).count();
        let cut = 1 + usize::from(steer.is_some_and(|id| s.outcome_of(&id) == "uncertain"));
        assert_eq!((of("cannot confirm"), of("Stopped")), (cut, 1), "{told:?}");
    }
}

#[test]
fn a_worker_that_ends_by_itself_confirms_no_stop() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "x");
    s.say("c1", "Work");
    let (turn, _) = s.start(&sid);
    stop(&mut s);
    s.exit(&sid);
    assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
    up(&mut s, &sid);
    opened(&mut s, &sid, &turn, None);
    assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
}

#[test]
fn the_deadline_of_a_turn_kept_over_a_restart_counts_its_silence_anew() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid, turn, _) = restarted(&dir, 60_000);
    up(&mut s, &sid);
    s.advance(9_000);
    assert!(!asked(&mut s, &sid), "stopped for the time without a core");
    let work = AdapterEvent::Work {
        turn,
        spend: Spend::default(),
        tools: None,
    };
    s.event(&sid, work);
    s.advance(9_000);
    assert!(!asked(&mut s, &sid), "its owner showed work");
    s.advance(2_000);
    assert!(asked(&mut s, &sid), "a silent turn has a deadline");
}

/// What a person can still be told of the messages nobody knows the outcome
/// of: theirs alone, and those of the present session alone.
#[test]
fn an_uncertain_message_is_unsettled_until_the_session_changes() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let lost = s.say("c1", "exposed");
    let _ = s.start(&sid);
    s.exit(&sid);
    s.boot(&sid);
    s.exit(&sid);
    s.boot(&sid);
    let _ = s.say("c1", "after it");
    s.serve(&sid, "served");
    let unsettled = |s: &Sim, who: &daimon_core::model::Author| {
        let of = s.core.unsettled_messages(&c("c1"), who);
        of.into_iter().map(|o| o.id).collect::<Vec<_>>()
    };
    assert_eq!(unsettled(&s, &human()), [lost]);
    assert!(unsettled(&s, &daimon_core::model::Author::Core).is_empty());
    let t = s.t();
    s.core
        .select_harness(t, &c("c1"), HarnessName::new("beta"), Some(human()), None)
        .unwrap();
    assert!(unsettled(&s, &human()).is_empty());
}

/// A stopped conversation holds its failed-open retry: nothing starts or ends
/// while it is stopped, the confirmed Stop stays confirmed, no wake churn
/// happens when `retry_at` passes, and `/resume` tries at once while keeping
/// the back-off count.
#[test]
fn a_stopped_conversation_holds_its_failed_open_retry_until_resumed() {
    for exited in [false, true] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "x");
        s.say("c1", "Hello");
        s.serve(&sid, "Hi");
        s.exit(&sid);
        up(&mut s, &sid);
        s.event(
            &sid,
            AdapterEvent::OpenFailed {
                holder: None,
                reason: "journal: damaged".into(),
                ended: true,
                account: false,
                gone: false,
                waits: false,
            },
        );
        if exited {
            s.exit(&sid);
        }
        stop(&mut s);
        assert!(s.core.stopped(&c("c1")));
        assert!(s.core.stop_confirmed(&c("c1")));
        assert_eq!(stop_state(&s).as_deref(), Some("stopped"));

        s.started.clear();
        s.ended.clear();
        let wake = s.core.wake().seen();
        let commits = s.core.stats().store.commits;

        // Clock moves well past `retry_at` (500 ms backoff) across several ticks.
        s.advance(600);
        s.advance(600);
        s.advance(600);
        assert!(
            s.started.is_empty(),
            "exited={exited}: started while stopped: {:?}",
            s.started
        );
        assert!(
            s.ended.is_empty(),
            "exited={exited}: ended while stopped: {:?}",
            s.ended
        );
        assert!(
            s.core.stop_confirmed(&c("c1")),
            "exited={exited}: confirmed Stop was unconfirmed"
        );
        assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
        assert_eq!(
            s.core.wake().seen(),
            wake,
            "exited={exited}: held retry bumped wake"
        );
        assert_eq!(
            s.core.stats().store.commits,
            commits,
            "exited={exited}: held retry committed"
        );

        // Resume tries at once, keeping the back-off count (1 -> 2 on another failure).
        let t = s.t();
        s.core.resume(t, &c("c1")).unwrap();
        s.drain();
        if exited {
            assert!(
                s.started.iter().any(|(id, _)| id == &sid),
                "kept retry starts worker at once on resume"
            );
            assert!(s.ended.is_empty());
            s.started.clear();
        } else {
            assert_eq!(
                s.ended,
                vec![sid.clone()],
                "kept retry ends failed worker at once on resume"
            );
            s.ended.clear();
            s.exit(&sid);
            assert!(s.started.iter().any(|(id, _)| id == &sid));
            s.started.clear();
        }

        up(&mut s, &sid);
        s.event(
            &sid,
            AdapterEvent::OpenFailed {
                holder: None,
                reason: "still closed".into(),
                ended: false,
                account: false,
                gone: false,
                waits: false,
            },
        );
        assert_eq!(
            s.obs().conversations[0].failed_opens,
            2,
            "back-off count was kept across the stop"
        );
        // Second failure waits 2 * 500 ms = 1000 ms, not 500 ms.
        s.advance(600);
        assert!(s.ended.is_empty(), "doubled back-off holds at 600 ms");
        s.advance(500);
        assert_eq!(s.ended, vec![sid.clone()]);
        s.ended.clear();
        s.exit(&sid);

        s.boot(&sid);
        assert!(s.obs().conversations[0].serving);
        let fresh = s.say("c1", "Back");
        s.serve(&sid, "back");
        assert_eq!(s.outcome_of(&fresh), "settled");
    }
}

/// A stop that is still being confirmed holds the failed-open retry too: the
/// waiting worker is neither ended nor replaced when `retry_at` falls due, and
/// once it confirms the stop, `/resume` tries at once.
#[test]
fn a_stopping_conversation_holds_its_failed_open_retry_until_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid, turn, original) = restarted(&dir, 0);
    up(&mut s, &sid);
    stop(&mut s);
    assert!(asked(&mut s, &sid));
    assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
    s.event(
        &sid,
        AdapterEvent::OpenFailed {
            holder: None,
            reason: "a process may still write it".into(),
            ended: false,
            account: false,
            gone: false,
            waits: true,
        },
    );
    assert!(s.core.stopped(&c("c1")) && !s.core.stop_confirmed(&c("c1")));

    s.started.clear();
    s.ended.clear();
    let wake = s.core.wake().seen();
    let commits = s.core.stats().store.commits;

    // Clock passes `retry_at` while the stop is still being confirmed.
    s.advance(600);
    s.advance(600);
    assert!(
        s.started.is_empty(),
        "started while stopping: {:?}",
        s.started
    );
    assert!(s.ended.is_empty(), "ended while stopping: {:?}", s.ended);
    assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
    assert_eq!(s.core.wake().seen(), wake);
    assert_eq!(s.core.stats().store.commits, commits);

    // The waiting worker reports the lost turn ended: stop is now confirmed.
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::WorkerEnded),
    );
    assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
    assert!(s.core.stop_confirmed(&c("c1")));
    assert_eq!(s.outcome_of(&original), "interrupted");

    // Still held after confirmation.
    s.advance(600);
    assert!(s.started.is_empty());
    assert!(s.ended.is_empty());
    assert!(s.core.stop_confirmed(&c("c1")));

    // Resume runs the kept retry at once and opens.
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    assert_eq!(s.ended, vec![sid.clone()]);
    s.ended.clear();
    s.exit(&sid);
    assert!(s.started.iter().any(|(id, _)| id == &sid));
    s.boot(&sid);
    assert!(s.obs().conversations[0].serving);
}

/// A worker that waits for the owner, or has the session to itself (`ended`).
fn fails(s: &mut Sim, sid: &SessionId, ended: bool) {
    up(s, sid);
    let reason = "a process may still write it".into();
    let (account, waits) = (false, !ended);
    s.event(
        sid,
        AdapterEvent::OpenFailed {
            holder: None,
            reason,
            ended,
            account,
            gone: false,
            waits,
        },
    );
}

fn starts(s: &mut Sim) -> usize {
    std::mem::take(&mut s.started).len()
}

fn no_work(s: &mut Sim, sid: &SessionId) -> bool {
    s.take_request(sid, |r| {
        matches!(r, Request::Prepare { .. } | Request::Commit { .. })
    })
    .is_none()
}

/// Resumed, the conversation serves what was written meanwhile.
fn goes_on(s: &mut Sim, sid: &SessionId, waits: &OriginalId) {
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    s.serve(sid, "served");
    assert_eq!(s.outcome_of(waits), "settled");
}

/// The worker that waited for the owner of a stopped turn died: another finds
/// out what became of that turn, and does nothing else. Until it knows,
/// nothing is called stopped.
#[test]
fn a_stop_is_not_left_alone_when_the_worker_that_waits_for_it_dies() {
    // The Stop comes before that worker says that it waits, while it waits, or
    // once it is gone; the turn ended with an outcome or was interrupted.
    for order in 0..3 {
        for known in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (mut s, sid, turn, original) = restarted(&dir, 0);
            if order == 0 {
                stop(&mut s);
            }
            fails(&mut s, &sid, false);
            if order == 1 {
                stop(&mut s);
            }
            starts(&mut s);
            s.exit(&sid);
            if order == 2 {
                stop(&mut s);
            }
            let waits = s.say("c1", "Then this");
            assert_eq!(starts(&mut s), 0, "it has its pace");
            assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
            s.advance(600);
            assert_eq!(starts(&mut s), 1, "order {order}: nobody finds out");
            s.advance(3_600_000);
            assert_eq!(starts(&mut s), 0, "one at a time");
            let t = s.t();
            assert!(s.core.resume(t, &c("c1")).is_err(), "it may still run");
            up(&mut s, &sid);
            assert!(asked(&mut s, &sid), "the stop is passed on");
            let done = TurnResult::Completed {
                parts: Vec::new(),
                files: Vec::new(),
            };
            opened(&mut s, &sid, &turn, known.then_some(done));
            assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
            assert_eq!(s.outcome_of(&original) == "interrupted", !known);
            assert!(no_work(&mut s, &sid), "it is stopped");
            goes_on(&mut s, &sid, &waits);
        }
    }
}

/// The same with workers that end before they say anything, or say again that
/// they wait and die: each is tried later than the one before, up to the
/// longest wait, and never without end between two. The first that is there
/// again is left to wait.
#[test]
fn workers_that_keep_dying_under_a_stop_are_started_again_at_a_bounded_pace() {
    let dir = tempfile::tempdir().unwrap();
    let longest = 8_000;
    let config = CoreConfig {
        retry_backoff_max_ms: longest,
        ..config()
    };
    let (mut s, sid, turn, original) = restarted_with(&dir, 0, &config);
    up(&mut s, &sid);
    stop(&mut s);
    starts(&mut s);
    s.exit(&sid);
    assert_eq!(starts(&mut s), 1, "once may be chance");
    let mut waited = Vec::new();
    for n in 0..14 {
        // Not even up; up and gone; up, waiting and gone.
        match n % 3 {
            0 => {}
            1 => up(&mut s, &sid),
            _ => fails(&mut s, &sid, false),
        }
        s.exit(&sid);
        let mut ms = 0;
        while starts(&mut s) == 0 {
            assert!(ms <= 2 * longest, "start {n}: never");
            s.advance(250);
            ms += 250;
        }
        assert_eq!(stop_state(&s).as_deref(), Some("stopping"));
        waited.push(ms);
    }
    assert!(waited.is_sorted(), "{waited:?}");
    assert!(waited[3] > waited[0], "{waited:?}");
    fails(&mut s, &sid, false);
    s.ended.clear();
    for _ in 0..5 {
        s.advance(3_600_000);
    }
    assert_eq!((starts(&mut s), s.ended.len()), (0, 0), "it waits");
    let ended = TurnResult::interrupted(InterruptCause::WorkerEnded);
    s.outcome(&sid, &turn, ended);
    assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
    assert_eq!(s.outcome_of(&original), "interrupted");
    // Nothing is left to find out: what is over does not start again.
    s.exit(&sid);
    s.advance(3_600_000);
    assert_eq!(starts(&mut s), 0);
    assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
    let waits = s.say("c1", "And now");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    assert_eq!(starts(&mut s), 1, "the resume starts it");
    s.boot(&sid);
    s.serve(&sid, "served");
    assert_eq!(s.outcome_of(&waits), "settled");
}

/// The entry starts again while it is stopping, and the worker that waited
/// before and the one that waits after both die.
#[test]
fn a_stop_that_was_not_confirmed_is_followed_over_a_restart_too() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid, turn, original) = restarted(&dir, 0);
    fails(&mut s, &sid, false);
    stop(&mut s);
    s.exit(&sid);
    let now = s.now + 100;
    drop(s);
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::reopen(&path, config(), caps(), now);
    assert_eq!(starts(&mut s), 1);
    fails(&mut s, &sid, false);
    s.exit(&sid);
    s.advance(600);
    assert_eq!(starts(&mut s), 1);
    up(&mut s, &sid);
    assert!(asked(&mut s, &sid));
    opened(&mut s, &sid, &turn, None);
    assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
    assert_eq!(s.outcome_of(&original), "interrupted");
}

/// No turn is left, only a lost one or a steer that nobody answered: what may
/// still run of it is found out the same way.
#[test]
fn what_a_lost_turn_left_is_found_out_under_a_stop_too() {
    for steered in [false, true] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "x");
        s.say("c1", "Work");
        let (turn, _) = s.start(&sid);
        if steered {
            s.say("c1", "And this");
        }
        s.outcome(&sid, &turn, TurnResult::Uncertain);
        s.exit(&sid);
        stop(&mut s);
        fails(&mut s, &sid, false);
        starts(&mut s);
        s.exit(&sid);
        s.advance(600);
        assert_eq!(starts(&mut s), 1, "steered={steered}");
        fails(&mut s, &sid, true);
        assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
        // It is over: the one that said so need not be there.
        s.exit(&sid);
        s.advance(3_600_000);
        if stop_state(&s).as_deref() == Some("stopping") {
            assert_eq!(starts(&mut s), 1, "steered={steered}");
            fails(&mut s, &sid, true);
        }
        let t = s.t();
        s.core.resume(t, &c("c1")).unwrap();
    }
}

/// A new worker whose probe fails waits for nobody: it is replaced.
#[test]
fn a_worker_that_fails_its_probe_does_not_hold_a_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid, turn, _) = restarted(&dir, 0);
    stop(&mut s);
    let other = |s: &mut Sim, healthy| {
        let descriptor = Descriptor {
            contract: CONTRACT_VERSION,
            harness: "x".into(),
            version: "v2".into(),
            profile: "sim".into(),
            capabilities: caps(),
        };
        s.event(&sid, AdapterEvent::Descriptor { descriptor });
        let result = ProbeResult {
            healthy,
            version: "v2".into(),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            quota: None,
            writer_yielded: None,
        };
        s.event(&sid, AdapterEvent::Probed { result });
    };
    other(&mut s, false);
    starts(&mut s);
    s.advance(600);
    assert_eq!(s.ended, std::slice::from_ref(&sid), "nobody finds out");
    s.exit(&sid);
    assert_eq!(starts(&mut s), 1);
    other(&mut s, true);
    assert!(s.take_open(&sid));
    opened(&mut s, &sid, &turn, None);
    assert_eq!(stop_state(&s).as_deref(), Some("stopped"));
}

/// A worker that gave up the open, in the words of an adapter that does not
/// say whether it waits.
fn gives_up(s: &mut Sim, sid: &SessionId) {
    let frame = r#"{"event":"open_failed","reason":"lock: Is a directory (os error 21)"}"#;
    s.event(sid, serde_json::from_str(frame).unwrap());
}

/// Nothing shows that a worker which did not open waits for the owner: whether
/// it ends or stays there, another one is asked for, at a bounded pace, and only
/// what that one says confirms the Stop.
#[test]
fn a_worker_that_gave_up_the_open_does_not_hold_a_stop() {
    for (early, stays) in [(true, true), (false, true), (true, false), (false, false)] {
        let at = format!("early={early} stays={stays}");
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid, turn, original) = restarted(&dir, 0);
        starts(&mut s);
        up(&mut s, &sid);
        if early {
            stop(&mut s);
            assert!(asked(&mut s, &sid));
        }
        gives_up(&mut s, &sid);
        if !early {
            stop(&mut s);
        }
        let mut waited = Vec::new();
        for _ in 0..5 {
            if !stays {
                s.exit(&sid);
            }
            assert_eq!((starts(&mut s), s.ended.len()), (0, 0), "{at}: no pause");
            let mut ms = 0;
            while s.ended.is_empty() && s.started.is_empty() {
                assert!(ms < 3_600_000, "{at}: nobody finds out");
                s.advance(250);
                ms += 250;
            }
            waited.push(ms);
            if stays {
                s.advance(3_600_000);
                assert_eq!((starts(&mut s), s.ended.len()), (0, 1), "{at}: beside it");
                s.ended.clear();
                s.exit(&sid);
            }
            assert_eq!(starts(&mut s), 1, "{at}");
            assert_eq!(stop_state(&s).as_deref(), Some("stopping"), "{at}");
            let t = s.t();
            assert!(
                s.core.resume(t, &c("c1")).is_err(),
                "{at}: it may still run"
            );
            up(&mut s, &sid);
            assert!(asked(&mut s, &sid), "{at}: the stop is passed on");
            gives_up(&mut s, &sid);
        }
        assert!(
            waited.is_sorted() && waited[4] > waited[0],
            "{at}: {waited:?}"
        );
        s.exit(&sid);
        s.advance(3_600_000);
        assert_eq!(starts(&mut s), 1, "{at}");
        up(&mut s, &sid);
        opened(&mut s, &sid, &turn, None);
        assert_eq!(stop_state(&s).as_deref(), Some("stopped"), "{at}");
        assert_eq!(s.outcome_of(&original), "interrupted", "{at}");
        let waits = s.say("c1", "Then this");
        assert!(no_work(&mut s, &sid), "{at}: it is stopped");
        goes_on(&mut s, &sid, &waits);
    }
}
