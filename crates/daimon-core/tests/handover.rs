//! The core's side of R2/R3 (M4): rest under the handover hold, external
//! writer evidence, export/import/verify of one conversation between two
//! cores, activation on the incoming core and retirement on the outgoing
//! one, so the native session has one writer at every instant.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, ControllerOp, IdentityCheck, ProbeResult, Request};
use daimon_core::engine::{ConversationBundle, WriterYield};
use daimon_core::ids::{RequestId, SessionId, Timestamp};
use daimon_core::model::{
    CommissionState, ConsultScope, GoalStatus, Phase, RefusalReason, ReportState, Visibility,
};
use daimon_core::provenance::{Born, Provenance};
use daimon_core::{CoreConfig, CoreError, Store};

fn spaced(space: &str) -> CoreConfig {
    CoreConfig {
        id_space: space.into(),
        ..config()
    }
}

#[test]
fn a_held_conversation_with_a_queued_original_and_a_goal_moves_and_runs_once_on_the_incoming_core()
{
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    let sid = a.conversation("t", "alpha");
    let t = a.t();
    a.core
        .set_goal(t, &c("t"), "finish the report".into(), human())
        .unwrap();
    a.drain();
    // Settle whatever the goal started, then hold and queue an original.
    while a.core.rest(&c("t")).unwrap().running_turn {
        a.serve(&sid, "progress");
    }
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "test").unwrap();
    let queued = a.say("t", "please also add the summary");
    assert_eq!(a.outcome_of(&queued), "queued");
    let rest = a.core.rest(&c("t")).unwrap();
    assert!(
        rest.held && !rest.running_turn && !rest.in_flight,
        "{rest:?}"
    );
    assert_eq!(
        a.core.writer_yield(&c("t")).unwrap(),
        Some(WriterYield::NotDeclared)
    );

    let bundle = a.core.export_conversation(&c("t")).unwrap();
    assert!(bundle.intact());
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    b.drain();
    assert!(b.started.is_empty(), "nothing runs before the flip");
    assert!(b.core.verify_conversation(&bundle).unwrap().is_empty());
    assert!(b.core.rest(&c("t")).unwrap().held);

    // The flip happens in the engine flag; then each core does its part.
    let t = b.t();
    b.core.activate_conversation(t, &c("t"), "test").unwrap();
    b.drain();
    assert_eq!(b.started.len(), 1);
    b.boot(&sid);
    let (_, inputs) = b.start(&sid);
    assert!(inputs.iter().any(|i| i.original == queued));
    let obs = b.obs();
    let goal = obs.goals.iter().find(|g| g.conversation == c("t")).unwrap();
    assert_eq!(goal.objective, "finish the report");
    assert_ne!(goal.status, GoalStatus::Complete);
    // The outgoing copy never runs again.
    let t = a.t();
    a.core.tick(t).unwrap();
    a.drain();
    assert!(a.take_prepare(&sid).is_none());
}

#[test]
fn a_running_turn_is_not_rest_and_a_bundle_that_changed_is_not_verified() {
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    let sid = a.conversation("t", "alpha");
    a.say("t", "hello");
    // A turn already running when the hold is placed finishes first (C5).
    let (turn, _) = a.start(&sid);
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "test").unwrap();
    assert!(!a.core.rest(&c("t")).unwrap().at_rest());
    a.complete(&sid, &turn, "hi");
    assert!(!a.core.rest(&c("t")).unwrap().running_turn);
    let mut bundle = a.core.export_conversation(&c("t")).unwrap();
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    // A later write on the outgoing side shows as a discrepancy.
    a.say("t", "late");
    let later = a.core.export_conversation(&c("t")).unwrap();
    assert!(!b.core.verify_conversation(&later).unwrap().is_empty());
    // A tampered bundle is refused.
    bundle.digest = "sha256:0".into();
    assert!(matches!(
        b.core.import_conversation(t, &bundle),
        Err(CoreError::Import(_))
    ));
}

#[test]
fn an_external_writer_yields_only_for_the_current_handover_and_a_probe_is_never_evidence() {
    let mut cap = caps();
    cap.external_writer = true;
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), cap);
    let sid = a.conversation("t", "alpha");
    let probe = |writer: Option<&str>| AdapterEvent::Probed {
        result: ProbeResult {
            healthy: true,
            version: "v1".into(),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            quota: None,
            writer_yielded: writer.map(str::to_string),
        },
    };
    let yielded = |handover: &str, evidence: Option<&str>| AdapterEvent::WriterYielded {
        handover: Some(handover.into()),
        evidence: evidence.map(str::to_string),
    };
    // A health probe (a version check) never yields the writer and is
    // never evidence, before or during a handover.
    let t = a.t();
    a.core.probe(t, &c("t")).unwrap();
    a.drain();
    assert!(
        !a.sent
            .iter()
            .any(|(_, r)| matches!(r, Request::YieldWriter { .. }))
    );
    a.event(&sid, probe(Some("console lock released")));
    assert_eq!(a.core.writer_yield(&c("t")).unwrap(), None);
    // A yield is asked only under the handover hold.
    let t = a.t();
    assert!(a.core.yield_writer(t, &c("t"), "h1").is_err());
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "handover h1").unwrap();
    a.event(&sid, probe(Some("console lock released")));
    assert_eq!(a.core.writer_yield(&c("t")).unwrap(), None);
    a.advance(5);
    let t = a.t();
    a.core.yield_writer(t, &c("t"), "h1").unwrap();
    a.drain();
    assert!(
        a.sent
            .iter()
            .any(|(_, r)| matches!(r, Request::YieldWriter { handover: Some(h) } if h == "h1"))
    );
    // Another handover's answer, or one without evidence, is not evidence.
    a.event(&sid, yielded("h0", Some("console: none attached")));
    assert_eq!(a.core.writer_yield(&c("t")).unwrap(), None);
    a.event(&sid, yielded("h1", None));
    assert_eq!(
        a.core.writer_yield(&c("t")).unwrap(),
        None,
        "a quiet console is not evidence"
    );
    a.event(&sid, yielded("h1", Some("console: none attached")));
    assert_eq!(
        a.core.writer_yield(&c("t")).unwrap(),
        Some(WriterYield::Yielded {
            evidence: "console: none attached".into()
        })
    );
    // Aborted: the writer is reclaimed (people may attach again).
    let t = a.t();
    a.core.release_handover(t, &c("t")).unwrap();
    a.drain();
    assert!(
        a.sent
            .iter()
            .any(|(_, r)| matches!(r, Request::YieldWriter { handover: None }))
    );
    assert_eq!(a.core.writer_yield(&c("t")).unwrap(), None);
    // A session whose worker never described itself gives no evidence.
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let bundle = a.core.export_conversation(&c("t")).unwrap();
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    assert_eq!(b.core.writer_yield(&c("t")).unwrap(), None);
}

#[test]
fn import_refuses_an_id_that_belongs_to_another_conversation() {
    let mut a = Sim::new();
    a.conversation("t", "alpha");
    a.say("t", "x");
    let bundle = a.core.export_conversation(&c("t")).unwrap();
    let mut b = Sim::new();
    b.conversation("u", "alpha");
    b.say("u", "y");
    let t = b.t();
    assert!(matches!(
        b.core.import_conversation(t, &bundle),
        Err(CoreError::Import(_))
    ));
    assert!(
        b.core
            .receive_consultation_return(
                t,
                &daimon_core::ids::ConsultationId::new("none"),
                &Provenance::of(Born::Carried {
                    mark: None,
                    text: "r"
                })
                .tells("r"),
                None,
                None,
                daimon_core::model::CommissionState::Done,
            )
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_round_trip_replaces_the_dormant_copy() {
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    let sid = a.conversation("t", "alpha");
    let first = a.say("t", "one");
    a.serve(&sid, "answer one");
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "out").unwrap();
    let out = a.core.export_conversation(&c("t")).unwrap();
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &out).unwrap();
    let t = b.t();
    b.core.activate_conversation(t, &c("t"), "test").unwrap();
    b.drain();
    b.boot(&sid);
    // The simulator numbers its surface dedup keys per simulator: its first
    // key repeats the imported "one" and is recognised as that duplicate.
    assert_eq!(b.say("t", "one again"), first);
    let second = b.say("t", "two");
    b.serve(&sid, "answer two");
    // And back.
    let t = b.t();
    b.core.hold_for_handover(t, &c("t"), "back").unwrap();
    let back = b.core.export_conversation(&c("t")).unwrap();
    let t = a.t();
    a.core.import_conversation(t, &back).unwrap();
    assert!(a.core.verify_conversation(&back).unwrap().is_empty());
    let t = a.t();
    a.core.activate_conversation(t, &c("t"), "test").unwrap();
    assert_eq!(a.outcome_of(&first), "settled");
    assert_eq!(a.outcome_of(&second), "settled");
    assert_eq!(a.original(&second).answers, 1);
}

#[test]
fn rest_needs_the_worker_ended_after_the_writer_evidence_and_an_abort_brings_it_back() {
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    let sid = a.conversation("t", "alpha");
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "test").unwrap();
    let rest = a.core.rest(&c("t")).unwrap();
    assert!(
        rest.quiet() && rest.worker && !rest.at_rest(),
        "a live writer is not rest: {rest:?}"
    );
    let t = a.t();
    assert_eq!(
        a.core.end_writer(t, &c("t")).unwrap(),
        WriterYield::NotDeclared
    );
    a.drain();
    assert_eq!(a.ended, vec![sid.clone()], "the worker is ended");
    assert!(a.core.rest(&c("t")).unwrap().at_rest());
    // The evidence stays for the handover.
    assert_eq!(
        a.core.writer_yield(&c("t")).unwrap(),
        Some(WriterYield::NotDeclared)
    );
    // Aborted: the conversation stays here and its worker comes back.
    let t = a.t();
    a.core.release_handover(t, &c("t")).unwrap();
    a.drain();
    assert!(a.started.iter().any(|(s, _)| s == &sid));
}

#[test]
fn without_writer_evidence_the_worker_is_not_ended() {
    let mut cap = caps();
    cap.external_writer = true;
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), cap);
    let sid = a.conversation("t", "alpha");
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "test").unwrap();
    let t = a.t();
    assert!(matches!(
        a.core.end_writer(t, &c("t")),
        Err(CoreError::NoWriterEvidence(_))
    ));
    a.drain();
    assert!(!a.ended.contains(&sid));
    assert!(a.core.rest(&c("t")).unwrap().worker);
}

#[test]
fn a_restart_under_the_handover_hold_does_not_bring_the_writer_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut a = Sim::with(spaced("a"), Store::open(&path).unwrap(), caps());
    let sid = a.conversation("t", "alpha");
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "test").unwrap();
    let t = a.t();
    a.core.end_writer(t, &c("t")).unwrap();
    a.drain();
    let now = a.now + 10;
    drop(a);
    let mut a = Sim::reopen(&path, spaced("a"), caps(), now);
    assert!(!a.started.iter().any(|(s, _)| s == &sid), "{:?}", a.started);
    // Without a worker there is no evidence until the handover resolves:
    // aborted, the worker comes back.
    let t = a.t();
    a.core.release_handover(t, &c("t")).unwrap();
    a.drain();
    assert!(a.started.iter().any(|(s, _)| s == &sid));
}

#[test]
fn an_imported_retained_original_stays_as_imported_until_activation_and_then_runs_once() {
    // M5 finding: the old engine keeps a session-request instruction
    // `retained_unsent` until its owner recovers it, and the translation
    // gives it retry_at 0. The retry sweep must not touch a copy under a
    // handover or dormant hold: verify compares the copy with the bundle,
    // and nothing of a dormant copy may change before the flip.
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    let sid = a.conversation("t", "alpha");
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "test").unwrap();
    let kept = a.say("t", "kept and not sent");
    let exported = a.core.export_conversation(&c("t")).unwrap();
    let mut docs = exported.docs.clone();
    let retained = serde_json::to_value(Phase::RetainedUnsent {
        retry_at: Timestamp(0),
        reason: RefusalReason::Unavailable,
    })
    .unwrap();
    docs.get_mut("original")
        .and_then(|o| o.get_mut(&kept.0))
        .expect("the original is in the bundle")["phase"] = retained;
    let bundle = ConversationBundle::new(c("t"), docs);

    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    b.advance(60_000);
    assert!(
        b.core.verify_conversation(&bundle).unwrap().is_empty(),
        "a dormant copy changed before the flip"
    );
    assert_eq!(b.outcome_of(&kept), "retained_unsent");
    assert!(b.started.is_empty(), "nothing runs before the flip");

    let t = b.t();
    b.core.activate_conversation(t, &c("t"), "test").unwrap();
    b.advance(10);
    assert_eq!(b.started.len(), 1);
    b.boot(&sid);
    let (_, inputs) = b.start(&sid);
    assert_eq!(inputs.iter().filter(|i| i.original == kept).count(), 1);
}

/// Asker `t` and executor `u` on core A (its store at `path`), with the open
/// commission `u` was asked for; `held`: `u` is under a handover already, and
/// did not take it yet.
fn asked(path: &std::path::Path, held: bool) -> (Sim, SessionId, SessionId, String) {
    let mut a = Sim::with(spaced("a"), Store::open(path).unwrap(), caps());
    let asker = a.conversation("t", "alpha");
    let executor = a.conversation("u", "beta");
    let t = a.t();
    a.core.set_reachable(t, &c("t"), vec![c("u")]).unwrap();
    if held {
        let t = a.t();
        a.core.hold_for_handover(t, &c("u"), "move").unwrap();
    }
    a.say("t", "get a verdict");
    let (turn, _) = a.start(&asker);
    let op = ControllerOp::Consult {
        to: c("u"),
        question: "is it ready?".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Shared,
        project: None,
    };
    a.event(
        &asker,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op,
        },
    );
    a.complete(&asker, &turn, "asked");
    let cid = a.obs().consultations[0].id.0.clone();
    (a, asker, executor, cid)
}

/// Moves a conversation from one core to another, whose worker comes up.
fn moves(from: &mut Sim, to: &mut Sim, conversation: &str, sid: &SessionId) {
    let of = c(conversation);
    let t = from.t();
    from.core.hold_for_handover(t, &of, "move").unwrap();
    let rest = from.core.rest(&of).unwrap();
    assert!(!rest.running_turn && !rest.in_flight, "{rest:?}");
    let bundle = from.core.export_conversation(&of).unwrap();
    let t = to.t();
    to.core.import_conversation(t, &bundle).unwrap();
    assert_eq!(to.core.verify_conversation(&bundle).unwrap(), [""; 0]);
    let t = to.t();
    to.core.activate_conversation(t, &of, "core").unwrap();
    to.drain();
    to.boot(sid);
}

/// Two answers of the executor, neither of which closes the commission.
fn two_answers(s: &mut Sim, executor: &SessionId, cid: &str) {
    s.serve(executor, "The first half is ready.");
    let op = ControllerOp::Report {
        commission: cid.into(),
        state: ReportState::Progress,
        text: "The second half runs.".into(),
    };
    s.event(
        executor,
        AdapterEvent::ControllerCall {
            call: RequestId::new("r"),
            turn: None,
            op,
        },
    );
}

/// How often the asker holds each of the two answers.
fn held(s: &Sim) -> (usize, usize) {
    let all = s.obs().originals;
    let of = |text: &str| {
        let ours = all.iter().filter(|o| o.conversation == c("t"));
        ours.filter(|o| o.text.contains(text)).count()
    };
    (of("The first half is ready."), of("The second half runs."))
}

/// The executor comes back to the core of its asker with two answers given
/// elsewhere: the asker gets both, in order and once, also when the journal
/// brought the first one before.
#[test]
fn a_handover_of_the_executor_brings_every_answer() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, _, executor, cid) = asked(&dir.path().join("core.sqlite"), true);
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    moves(&mut a, &mut b, "u", &executor);
    two_answers(&mut b, &executor, &cid);
    moves(&mut b, &mut a, "u", &executor);
    assert_eq!(held(&a), (1, 1));
    let all = a.obs();
    let m = all.consultations[0].commission.clone().unwrap();
    let texts: Vec<&str> = m
        .returns
        .iter()
        .filter_map(|id| all.originals.iter().find(|o| &o.id == id))
        .map(|o| o.text.as_str())
        .collect();
    assert!(texts[0].contains("first half") && texts[1].contains("second half"));
    assert_eq!(m.state, CommissionState::Progress);
    // And away and back again: nothing is given twice.
    moves(&mut a, &mut b, "u", &executor);
    moves(&mut b, &mut a, "u", &executor);
    assert_eq!(held(&a), (1, 1));
}

/// A return its record lists and no document holds is a discrepancy.
#[test]
fn a_lost_return_is_a_discrepancy() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, _, executor, cid) = asked(&dir.path().join("core.sqlite"), false);
    two_answers(&mut a, &executor, &cid);
    let whole = a.core.export_conversation(&c("t")).unwrap();
    let mut docs = whole.docs;
    let lost = a.obs().consultations[0].commission.clone().unwrap().returns[0].clone();
    docs.get_mut("original").unwrap().remove(&lost.0).unwrap();
    let bundle = ConversationBundle::new(c("t"), docs);
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    let found = b.core.verify_conversation(&bundle).unwrap();
    let missing = format!("return {lost} of consultation {cid} lost");
    assert!(found.contains(&missing), "{found:?}");
}

/// The Stop of a Topic holds for what was before it: on a core that has made
/// less than the one it comes from, what is new is not taken for that.
#[test]
fn work_after_a_move_is_not_from_before_the_last_stop() {
    let halts = daimon_core::contract::Capabilities {
        halt: true,
        ..caps()
    };
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), halts.clone());
    let sid = a.conversation("t", "alpha");
    a.conversation("other", "alpha");
    for _ in 0..30 {
        a.say("other", "more");
    }
    let rests = |s: &mut Sim| {
        let (order, runs, background) = (s.halts[&sid], None, Vec::new());
        let rests = AdapterEvent::Halted {
            order,
            runs,
            background,
        };
        s.event(&sid, rests);
    };
    let t = a.t();
    a.core.stop(t, &c("t"), &human()).unwrap();
    a.drain();
    rests(&mut a);
    let t = a.t();
    a.core.resume(t, &c("t")).unwrap();
    a.core.hold_for_handover(t, &c("t"), "test").unwrap();
    a.drain();
    let bundle = a.core.export_conversation(&c("t")).unwrap();
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), halts);
    b.now = a.now;
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    b.core.activate_conversation(t, &c("t"), "test").unwrap();
    b.drain();
    b.boot(&sid);
    let o = b.say("t", "go on");
    let (turn, _) = b.start(&sid);
    let t = b.t();
    let (order, until) = (daimon_core::ids::Order::core(t, u64::MAX), t.plus(60_000));
    b.pause("t", order, until);
    let cause = daimon_core::model::InterruptCause::Requested;
    let result = daimon_core::model::TurnResult::interrupted(cause);
    b.outcome(&sid, &turn, result);
    rests(&mut b);
    b.advance(60_000);
    let (_, inputs) = b.start(&sid);
    assert!(inputs.len() == 1 && inputs[0].original == o, "{inputs:?}");
}

/// A Topic whose turn gives again what a pause cut moves only after that turn,
/// and what the person wrote meanwhile goes with it, for a turn of its own.
#[test]
fn what_waits_behind_a_cut_work_that_goes_on_moves_for_its_own_turn() {
    let halts = daimon_core::contract::Capabilities {
        halt: true,
        ..caps()
    };
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), halts.clone());
    let sid = a.conversation("t", "alpha");
    let old = a.say("t", "build it");
    let (turn, _) = a.start(&sid);
    let t = a.t();
    let (order, until) = (daimon_core::ids::Order::core(t, u64::MAX), t.plus(5_000));
    a.pause("t", order, until);
    let cause = daimon_core::model::InterruptCause::Requested;
    let result = daimon_core::model::TurnResult::interrupted(cause);
    a.outcome(&sid, &turn, result);
    let rests = AdapterEvent::Halted {
        order: a.halts[&sid],
        runs: None,
        background: Vec::new(),
    };
    a.event(&sid, rests);
    a.advance(6_000);
    let (goes_on, inputs) = a.start(&sid);
    assert!(inputs.len() == 1 && inputs[0].original == old, "{inputs:?}");
    let new = a.say("t", "and the weather?");
    let t = a.t();
    a.core.hold_for_handover(t, &c("t"), "test").unwrap();
    a.drain();
    assert!(a.core.rest(&c("t")).unwrap().running_turn, "it ends first");
    let steers = |r: &Request| matches!(r, Request::Steer { .. });
    assert!(a.take_request(&sid, steers).is_none(), "into what goes on");
    a.complete(&sid, &goes_on, "built");
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), halts);
    b.now = a.now;
    moves(&mut a, &mut b, "t", &sid);
    let (own, inputs) = b.start(&sid);
    assert!(inputs.len() == 1 && inputs[0].original == new, "{inputs:?}");
    b.complete(&sid, &own, "sunny");
    assert_eq!(b.outcome_of(&new), "settled");
    b.advance(60_000);
    assert!(b.take_prepare(&sid).is_none(), "once each");
}
