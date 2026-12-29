//! Review M2-r3 point 3: the host tells the core a worker ended only after
//! observing the end of that instance. With reaping failing, the
//! conversation stays "stopping"; once the end is observed, "Stopped" is
//! said once.

use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

use daimon_conformance::{AdapterSpec, Ctx, HUMAN, descriptor, sibling_executable};
use daimon_core::ids::{ConversationId, HumanId, Timestamp};
use daimon_core::lease;
use daimon_core::model::Author;
use daimon_core::process::ProcessId;

fn stop_state(x: &mut Ctx) -> Option<String> {
    x.obs()
        .conversations
        .into_iter()
        .find(|c| c.id.as_str() == "c1")
        .and_then(|c| c.stop_state)
}

fn stopped_notices(x: &mut Ctx) -> usize {
    x.obs()
        .deliveries
        .iter()
        .filter(|d| d.text.starts_with("Stopped"))
        .count()
}

#[test]
fn stopped_only_after_the_worker_end_is_observed() {
    let program = sibling_executable("daimon-reference-adapter")
        .expect("build daimon-adapter-reference before this test");
    let spec = AdapterSpec {
        program,
        args: Vec::new(),
    };
    // No native interrupt: the core asks the host to end the worker.
    let caps = descriptor(&spec, "end-worker")
        .expect("descriptor")
        .capabilities;
    let mut x = Ctx::new(&spec, "end-worker", caps, |_| {}).expect("context");
    x.say("c1", "Long work [fixture:hold]").expect("say");
    x.wait("running", Duration::from_secs(10), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })
    .expect("running");
    x.host().inject_wait_failures(15);
    x.core()
        .stop(
            Timestamp::now(),
            &ConversationId::new("c1"),
            &Author::Human {
                id: HumanId::new(HUMAN),
            },
        )
        .expect("stop");
    x.apply();
    // Reaping keeps failing: the end is not observed, nothing is confirmed.
    for _ in 0..8 {
        x.idle(20).expect("idle");
        assert_eq!(
            stop_state(&mut x).as_deref(),
            Some("stopping"),
            "stopped without an observed end"
        );
        assert_eq!(stopped_notices(&mut x), 0);
    }
    x.wait("stopped", Duration::from_secs(10), |o| {
        o.conversations
            .iter()
            .any(|c| c.id.as_str() == "c1" && c.stop_state.as_deref() == Some("stopped"))
    })
    .expect("stopped once the end is observed");
    x.idle(300).expect("idle");
    assert_eq!(stopped_notices(&mut x), 1);
}

fn pending_stop(x: &mut Ctx) -> daimon_core::ids::SessionId {
    // Native interrupt, slow to confirm: the stop stays pending.
    x.say("c1", "Long work [fixture:hold,slow_interrupt=60000]")
        .expect("say");
    x.wait("running", Duration::from_secs(10), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })
    .expect("running");
    x.core()
        .stop(
            Timestamp::now(),
            &ConversationId::new("c1"),
            &Author::Human {
                id: HumanId::new(HUMAN),
            },
        )
        .expect("stop");
    x.apply();
    x.idle(100).expect("idle");
    assert_eq!(stop_state(x).as_deref(), Some("stopping"));
    x.obs()
        .conversations
        .into_iter()
        .find(|c| c.id.as_str() == "c1")
        .and_then(|c| c.session)
        .expect("session")
}

/// Review M2-r4: a worker whose output closes during a pending stop is not
/// taken as ended until the process is reaped: no "Stopped" and no
/// replacement before; one "Stopped" after.
#[test]
fn closed_output_during_a_pending_stop_waits_for_the_observed_end() {
    let program = sibling_executable("daimon-reference-adapter")
        .expect("build daimon-adapter-reference before this test");
    let spec = AdapterSpec {
        program,
        args: Vec::new(),
    };
    let caps = descriptor(&spec, "minimal")
        .expect("descriptor")
        .capabilities;
    let mut x = Ctx::new(&spec, "minimal", caps, |_| {}).expect("context");
    let sid = pending_stop(&mut x);
    let starts = x.host().starts.get(&sid).copied().unwrap_or(0);
    x.host().inject_wait_failures(15);
    x.host().crash_worker(&sid); // its output closes
    for _ in 0..8 {
        x.idle(20).expect("idle");
        assert_eq!(
            stop_state(&mut x).as_deref(),
            Some("stopping"),
            "stopped on a closed pipe"
        );
        assert_eq!(stopped_notices(&mut x), 0);
        assert_eq!(
            x.host().starts.get(&sid).copied().unwrap_or(0),
            starts,
            "replaced before the end was observed"
        );
    }
    x.wait("stopped", Duration::from_secs(10), |o| {
        o.conversations
            .iter()
            .any(|c| c.id.as_str() == "c1" && c.stop_state.as_deref() == Some("stopped"))
    })
    .expect("stopped once the end is observed");
    x.idle(400).expect("idle");
    assert_eq!(stopped_notices(&mut x), 1);
}

/// Review M2-r4: when the store fails right after the end was observed, only
/// the notification is retried; one "Stopped".
#[test]
fn failed_commit_after_the_observed_end_retries_only_the_notification() {
    let program = sibling_executable("daimon-reference-adapter")
        .expect("build daimon-adapter-reference before this test");
    let spec = AdapterSpec {
        program,
        args: Vec::new(),
    };
    let caps = descriptor(&spec, "minimal")
        .expect("descriptor")
        .capabilities;
    let mut x = Ctx::new(&spec, "minimal", caps, |_| {}).expect("context");
    let sid = pending_stop(&mut x);
    x.core().inject_commit_failures(1);
    x.host().crash_worker(&sid);
    x.wait("stopped", Duration::from_secs(10), |o| {
        o.conversations
            .iter()
            .any(|c| c.id.as_str() == "c1" && c.stop_state.as_deref() == Some("stopped"))
    })
    .expect("stopped after the retried notification");
    x.idle(400).expect("idle");
    assert_eq!(stopped_notices(&mut x), 1);
}

/// The worker is told to end and does not: nobody is told that it stopped, the
/// person is told that it has not, once, and that it stopped when it has.
#[test]
fn a_worker_that_does_not_end_is_told_before_it_is_said_to_be_stopped() {
    let program = sibling_executable("daimon-reference-adapter")
        .expect("build daimon-adapter-reference before this test");
    let spec = AdapterSpec {
        program,
        args: Vec::new(),
    };
    let caps = descriptor(&spec, "minimal")
        .expect("descriptor")
        .capabilities;
    let mut x = Ctx::new(&spec, "minimal", caps, |_| {}).expect("context");
    let sid = pending_stop(&mut x);
    let unended = |o: &daimon_core::observe::Observation| {
        let told = o.deliveries.iter();
        told.filter(|d| d.text.starts_with("Not stopped yet"))
            .count()
    };
    x.host().inject_wait_failures(u32::MAX);
    x.wait("told", Duration::from_secs(30), |o| unended(o) == 1)
        .expect("told that it does not end");
    x.idle(500).expect("idle");
    assert_eq!(unended(&x.obs()), 1);
    assert_eq!(stop_state(&mut x).as_deref(), Some("stopping"));
    assert_eq!(stopped_notices(&mut x), 0);
    x.host().inject_wait_failures(0);
    x.wait("stopped", Duration::from_secs(10), |o| {
        o.conversations
            .iter()
            .any(|c| c.session.as_ref() == Some(&sid) && c.stop_state.as_deref() == Some("stopped"))
    })
    .expect("stopped once the end is observed");
    assert_eq!(stopped_notices(&mut x), 1);
}

/// A conversation at the point of a handover where its worker is told to end:
/// it answered, and is quiet under the hold.
fn quiet_for_a_handover() -> (Ctx, ConversationId, daimon_core::ids::SessionId) {
    let program = sibling_executable("daimon-reference-adapter")
        .expect("build daimon-adapter-reference before this test");
    let spec = AdapterSpec {
        program,
        args: Vec::new(),
    };
    let caps = descriptor(&spec, "minimal")
        .expect("descriptor")
        .capabilities;
    let mut x = Ctx::new(&spec, "minimal", caps, |_| {}).expect("context");
    let c1 = ConversationId::new("c1");
    let id = x.say("c1", "Before the handover").expect("say");
    x.wait_outcome(&id, "settled").expect("settled");
    x.publish_all().expect("published");
    x.core()
        .hold_for_handover(Timestamp::now(), &c1, "h1")
        .expect("hold");
    for _ in 0..500 {
        if x.core().rest(&c1).expect("rest").quiet() {
            break;
        }
        x.idle(10).expect("idle");
    }
    assert!(x.core().rest(&c1).expect("rest").quiet());
    let session = x
        .obs()
        .conversations
        .into_iter()
        .find(|c| c.id == c1)
        .and_then(|c| c.session)
        .expect("session");
    (x, c1, session)
}

/// A worker ended for a handover whose end is not seen in time still counts
/// as alive; once that end is seen the conversation is at rest by itself,
/// and no other worker starts under the hold.
#[test]
fn a_handover_reaches_rest_once_a_late_end_is_observed() {
    let (mut x, c1, session) = quiet_for_a_handover();
    let starts = x.host().starts.get(&session).copied();
    x.host().inject_wait_failures(u32::MAX);
    x.core().end_writer(Timestamp::now(), &c1).expect("ended");
    x.apply();
    for _ in 0..8 {
        x.idle(20).expect("idle");
        let rest = x.core().rest(&c1).expect("rest");
        assert!(rest.worker && !rest.at_rest(), "its end was not seen");
    }
    // Asked again, it does not forget the worker that may still run.
    assert!(x.core().end_writer(Timestamp::now(), &c1).is_err());
    x.apply();
    assert!(!x.core().rest(&c1).expect("rest").at_rest());
    x.host().inject_wait_failures(0);
    for _ in 0..200 {
        if x.core().rest(&c1).expect("rest").at_rest() {
            break;
        }
        x.idle(20).expect("idle");
    }
    let rest = x.core().rest(&c1).expect("rest");
    assert!(rest.at_rest(), "never at rest: {rest:?}");
    x.idle(300).expect("idle");
    assert!(x.core().rest(&c1).expect("rest").at_rest());
    assert_eq!(x.host().starts.get(&session).copied(), starts);
}

/// The handover is called off while the end of that worker is still not
/// seen: no second one starts beside it. Once it is seen, one does, and the
/// conversation goes on.
#[test]
fn a_handover_called_off_before_a_late_end_gets_its_worker_back() {
    let (mut x, c1, session) = quiet_for_a_handover();
    let starts = x.host().starts.get(&session).copied().unwrap_or(0);
    x.host().inject_wait_failures(u32::MAX);
    x.core().end_writer(Timestamp::now(), &c1).expect("ended");
    x.apply();
    x.core()
        .release_handover(Timestamp::now(), &c1)
        .expect("released");
    x.apply();
    let id = x.say("c1", "After it was called off").expect("say");
    x.idle(300).expect("idle");
    assert_eq!(
        x.host().starts.get(&session).copied(),
        Some(starts),
        "a second worker beside one that may run"
    );
    x.host().inject_wait_failures(0);
    x.wait_outcome(&id, "settled").expect("served again");
    assert_eq!(x.host().starts.get(&session).copied(), Some(starts + 1));
}

/// A Stop is pending, and the host leaves without having seen the end of what
/// it cancelled. None of it does anything more, whoever is or is not there:
/// it stays stopped, and it is written which process whoever comes next ends.
#[test]
fn what_a_stop_cancelled_never_goes_on_when_the_host_leaves() {
    let program = sibling_executable("daimon-reference-adapter")
        .expect("build daimon-adapter-reference before this test");
    let dir = tempfile::tempdir().expect("dir");
    // Deep enough that two tries without time do not end it. Every level
    // writes after a while, with no input to wait for, in a file of its worker:
    // the script also runs to tell what the adapter can do.
    let deep = dir.path().join("deep");
    let text = "#!/bin/sh\nif [ \"$1\" = level ]; then\n  \
        [ \"$2\" -gt 1 ] && { \"$0\" level $(($2 - 1)) \"$3\" & }\n  \
        [ \"$2\" = 1 ] && : >\"$0.ready.$3\"\n  sleep 4\n  echo \"$2\" >>\"$0.wrote.$3\"\n  exit\nfi\n\
        \"$0\" level 12 $$ </dev/null >/dev/null 2>&1 &\nADAPTER \"$@\"\n";
    let text = text.replace("ADAPTER", &program.display().to_string());
    std::fs::write(&deep, text).expect("script");
    std::fs::set_permissions(&deep, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let mut spec = AdapterSpec {
        program,
        args: Vec::new(),
    };
    let caps = descriptor(&spec, "end-worker")
        .expect("descriptor")
        .capabilities;
    spec.program.clone_from(&deep);
    let mut x = Ctx::new(&spec, "end-worker", caps, |_| {}).expect("context");
    x.host().set_end_wait(Duration::ZERO);
    x.say("c1", "Long work [fixture:hold]").expect("say");
    x.wait("running", Duration::from_secs(10), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })
    .expect("running");
    let ready = || {
        let files = std::fs::read_dir(dir.path()).expect("dir").flatten();
        let mut names = files.filter_map(|f| f.file_name().into_string().ok());
        names.any(|n| {
            n.strip_prefix("deep.ready.")
                .is_some_and(|pid| std::path::Path::new("/proc").join(pid).exists())
        })
    };
    x.wait("every level", Duration::from_secs(3), |_| ready())
        .expect("every level started");
    let state = x.state_dir();
    let human = Author::Human {
        id: HumanId::new(HUMAN),
    };
    x.core()
        .stop(Timestamp::now(), &ConversationId::new("c1"), &human)
        .expect("stop");
    x.apply();
    assert_eq!(stop_state(&mut x).as_deref(), Some("stopping"));
    x.host().shutdown();

    let said = || -> Vec<ProcessId> {
        let files = std::fs::read_dir(&state).expect("state").flatten();
        let names = files.filter_map(|f| f.file_name().into_string().ok());
        names
            .filter_map(|n| {
                let mut parts = n.strip_prefix("ending-")?.splitn(3, '-');
                Some(ProcessId {
                    pid: parts.next()?.parse().ok()?,
                    start: parts.next()?.parse().ok()?,
                    boot: parts.next()?.to_owned(),
                })
            })
            .collect()
    };
    let left = said();
    let [worker] = &left[..] else {
        panic!("which one is being ended is not written: {left:?}");
    };
    let wrote = dir.path().join(format!("deep.wrote.{}", worker.pid));
    assert!(worker.runs(), "it ended: nothing was tested");
    std::thread::sleep(Duration::from_secs(6));
    assert!(!wrote.exists(), "cancelled work went on");
    assert!(worker.children_below().expect("below").len() >= 5);
    // Whoever comes next ends it, and only then is it forgotten.
    assert!(lease::being_ended(&state, worker));
    assert!(lease::end(Some(&state), worker, Duration::from_secs(20)));
    assert!(!worker.runs() && said().is_empty());
    std::thread::sleep(Duration::from_secs(5));
    assert!(!wrote.exists(), "cancelled work went on");
}
