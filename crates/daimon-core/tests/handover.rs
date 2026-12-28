//! The core's side of R2/R3 (M4): rest under the handover hold, external
//! writer evidence, export/import/verify of one conversation between two
//! cores, activation on the incoming core and retirement on the outgoing
//! one, so the native session has one writer at every instant.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, ControllerOp, IdentityCheck, ProbeResult, Request, SteerAck,
};
use daimon_core::engine::{ConversationBundle, ReturnKey, WriterYield};
use daimon_core::ids::{RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    CommissionState, ConsultScope, ConsultationState, GoalStatus, Phase, RefusalReason,
    ReportState, Visibility,
};
use daimon_core::provenance::{Born, Provenance, Told};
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
    let t = a.t();
    a.core.retire_conversation(t, &c("t"), "moved").unwrap();
    a.drain();
    assert_eq!(a.ended, vec![sid.clone()]);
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
                &carried("r", None),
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
    let t = a.t();
    a.core.retire_conversation(t, &c("t"), "moved").unwrap();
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
    let t = from.t();
    from.core.retire_conversation(t, &of, "moved").unwrap();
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

/// A text as it comes from the other engine.
fn carried(text: &str, mark: Option<&daimon_core::model::ProjectMark>) -> Told {
    Provenance::of(Born::Carried { mark, text }).tells(text)
}

fn journal_brings(s: &mut Sim, r: &daimon_core::engine::OutboundReturn) {
    let t = s.t();
    s.core
        .receive_consultation_return(
            t,
            &r.consultation,
            &carried(&r.text, r.project.as_ref()),
            r.answer.clone(),
            Some(ReturnKey::Given(r.original.clone())),
            r.state,
        )
        .unwrap();
    s.drain();
}

/// The asker comes back to the core where its executor answered twice while
/// it was away: both answers wait for it, also after a restart, and each one
/// is there once, also when the journal carried the first one before or
/// brings both again.
#[test]
fn a_handover_of_the_asker_keeps_every_pending_return() {
    for carried in [0, 1] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let (mut a, asker, executor, cid) = asked(&path, false);
        let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
        moves(&mut a, &mut b, "t", &asker);
        two_answers(&mut a, &executor, &cid);
        let journal = a.core.outbound_returns("core");
        assert_eq!(journal.len(), 2);
        assert!(journal[0].text.contains("first half"), "in order");
        assert_eq!(journal[1].state, CommissionState::Progress);
        for r in &journal[..carried] {
            journal_brings(&mut b, r);
            b.serve(&asker, "Half of it is ready.");
        }
        moves(&mut b, &mut a, "t", &asker);
        assert_eq!(held(&a), (1, 1), "carried {carried}");
        let now = a.now + 10;
        drop(a);
        let mut a = Sim::reopen(&path, spaced("a"), caps(), now);
        a.boot(&asker);
        assert_eq!(held(&a), (1, 1), "carried {carried}, restarted");
        for r in &journal {
            journal_brings(&mut a, r);
        }
        assert_eq!(held(&a), (1, 1), "carried {carried}, brought again");
        let m = a.obs().consultations[0].commission.clone().unwrap();
        assert_eq!(m.returns.len(), 2, "{m:?}");
    }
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

/// One step of what can happen to a commission whose two sides move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// The asker moves to the other core.
    Asker,
    /// The executor does.
    Executor,
    /// The executor gives another result, which leaves it open.
    Result,
    /// The journal carries what is owed, and the asker reads what it has.
    Read,
    /// The asker closes it by its own word.
    Close,
}

/// Two cores, the two sides of one commission, and what each was told.
struct Moves {
    cores: [Sim; 2],
    sids: [SessionId; 2],
    cid: String,
    /// Where the asker and the executor live.
    at: [usize; 2],
    given: usize,
    /// Where its last result leaves it.
    stands: CommissionState,
    /// How many results were given before the asker closed it.
    owed: Option<usize>,
    read: Vec<String>,
}

impl Moves {
    fn new(dir: &std::path::Path) -> Self {
        let (a, asker, executor, cid) = asked(&dir.join("core.sqlite"), true);
        let b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
        Self {
            cores: [a, b],
            sids: [asker, executor],
            cid,
            at: [0, 0],
            given: 0,
            stands: CommissionState::Asked,
            owed: None,
            read: Vec::new(),
        }
    }

    /// A side moves at rest: what it has in hand is read or answered first.
    fn go(&mut self, side: usize) {
        if side == 0 {
            self.read_all();
        } else if let Some(turn) = self.cores[self.at[1]].take_prepare(&self.sids[1]) {
            self.given += 1;
            let text = format!("<result {}>", self.given);
            self.answer(&turn.0, &text);
        }
        let conversation = ["t", "u"][side];
        let [a, b] = &mut self.cores;
        let (from, to) = if self.at[side] == 0 { (a, b) } else { (b, a) };
        moves(from, to, conversation, &self.sids[side]);
        self.at[side] = 1 - self.at[side];
    }

    fn answer(&mut self, turn: &TurnId, text: &str) {
        let s = &mut self.cores[self.at[1]];
        s.event(&self.sids[1], AdapterEvent::Prepared { turn: turn.clone() });
        s.complete(&self.sids[1], turn, text);
        self.stands = CommissionState::Answered;
    }

    /// What a side says: in the turn that has the question, else by a report.
    fn report(&mut self, side: usize, state: ReportState, text: String) {
        let s = &mut self.cores[self.at[side]];
        if side == 1 {
            // It did not take the question before the first step.
            let t = s.t();
            s.core.release_handover(t, &c("u")).unwrap();
            s.drain();
            if let Some((turn, _)) = s.take_prepare(&self.sids[1]) {
                return self.answer(&turn, &text);
            }
        }
        let op = ControllerOp::Report {
            commission: self.cid.clone(),
            state,
            text,
        };
        let call = RequestId::new("r");
        let turn = None;
        s.event(
            &self.sids[side],
            AdapterEvent::ControllerCall { call, turn, op },
        );
        self.stands = state.into();
    }

    fn take(&mut self, step: Step) {
        match step {
            Step::Asker => self.go(0),
            Step::Executor => self.go(1),
            Step::Result => {
                self.given += 1;
                let text = format!("<result {}>", self.given);
                self.report(1, ReportState::Progress, text);
            }
            Step::Read => {
                for from in [0, 1] {
                    for r in self.cores[from].core.outbound_returns("core") {
                        let home = &mut self.cores[self.at[0]];
                        journal_brings(home, &r);
                    }
                }
                self.read_all();
            }
            Step::Close => {
                self.owed.get_or_insert(self.given);
                self.read_all();
                self.report(0, ReportState::Done, "I have what I need.".into());
            }
        }
    }

    fn read_all(&mut self) {
        let s = &mut self.cores[self.at[0]];
        while let Some((turn, inputs)) = s.take_prepare(&self.sids[0]) {
            s.event(&self.sids[0], AdapterEvent::Prepared { turn: turn.clone() });
            self.read.extend(inputs.into_iter().map(|i| i.text));
            // What came next enters the turn that runs.
            while let Some(Request::Steer { input, .. }) =
                s.take_request(&self.sids[0], |r| matches!(r, Request::Steer { .. }))
            {
                self.read.push(input.text);
                let ack = SteerAck::Incorporated;
                let attempt = input.attempt;
                let read = AdapterEvent::Steered {
                    attempt,
                    ack,
                    unread: false,
                };
                s.event(&self.sids[0], read);
            }
            s.complete(&self.sids[0], &turn, "read");
        }
    }

    /// Each result is there once at most, and read once at most.
    fn check(&self, steps: &[Step]) {
        let all = self.cores[self.at[0]].obs().originals;
        for n in 1..=self.given {
            let text = format!("<result {n}>");
            let ours = all.iter().filter(|o| o.conversation == c("t"));
            let held = ours.filter(|o| o.text.contains(&text)).count();
            let read = self.read.iter().filter(|r| r.contains(&text)).count();
            assert!(
                held <= 1 && read <= 1,
                "{steps:?}: {text} {held}, read {read}"
            );
        }
    }

    /// Both sides on one core and nothing under way: each result was read
    /// once, in the order it was given, and is one of the commission's.
    fn settle(&mut self, steps: &[Step]) {
        if self.at[0] != self.at[1] {
            self.take(Step::Executor);
        }
        self.take(Step::Read);
        self.check(steps);
        let obs = self.cores[self.at[0]].obs();
        let [record] = &obs.consultations[..] else {
            panic!("{steps:?}: {:?}", obs.consultations);
        };
        let m = record.commission.clone().unwrap();
        let read: Vec<usize> = (1..=self.given)
            .filter(|n| {
                self.read
                    .iter()
                    .any(|r| r.contains(&format!("<result {n}>")))
            })
            .collect();
        // What was given before the asker closed it is never lost.
        let owed = self.owed.unwrap_or(self.given);
        assert!(
            (1..=owed).all(|n| read.contains(&n)),
            "{steps:?}: {read:?} {record:?} {:?}",
            obs.originals
        );
        assert_eq!(m.returns.len(), read.len(), "{steps:?}: {m:?}");
        let mut ids = m.returns.clone();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), m.returns.len(), "{steps:?}: {m:?}");
        let closed = record.state != ConsultationState::Open;
        assert_eq!(closed, self.owed.is_some(), "{steps:?}: {record:?}");
        let stands = if closed {
            CommissionState::Done
        } else {
            self.stands
        };
        assert_eq!(m.state, stands, "{steps:?}");
        for sim in &self.cores {
            for r in sim.core.outbound_returns("core") {
                assert!(ids.contains(&r.original), "{steps:?}: {r:?}");
            }
        }
    }
}

fn run(steps: &[Step]) {
    let dir = tempfile::tempdir().unwrap();
    let mut m = Moves::new(dir.path());
    for step in steps {
        m.take(*step);
        m.check(steps);
    }
    m.settle(steps);
}

/// Every order of moves of either side, results, reads and the asker's own
/// closing, five steps deep: each result reaches the asker once.
#[test]
fn every_order_of_moves_gives_each_result_once() {
    use Step::{Asker, Close, Executor, Read, Result};
    let mut all: Vec<Vec<Step>> = vec![Vec::new()];
    for _ in 0..5 {
        let longer = all.iter().flat_map(|w| {
            [Asker, Executor, Result, Read, Close].map(|s| [w.as_slice(), &[s]].concat())
        });
        all = longer.collect();
    }
    // Shorter ones are the beginnings of these, each checked on the way.
    for steps in all.iter().filter(|w| w.contains(&Result)) {
        run(steps);
    }
}

/// Two results given and read, or not read yet, and then every order of six
/// moves of the two sides.
#[test]
fn results_given_once_stay_one_through_every_move() {
    use Step::{Asker, Executor, Read, Result};
    let begun = [
        vec![Asker, Result, Result, Read],
        vec![Asker, Result, Result],
        vec![Executor, Result, Result],
        vec![Result, Read, Result],
    ];
    for start in begun {
        for word in 0..64_u32 {
            let moves = (0..6).map(|n| if word >> n & 1 == 0 { Asker } else { Executor });
            run(&start.iter().copied().chain(moves).collect::<Vec<_>>());
        }
    }
}

/// A result nobody read yet, for a commission its asker closed while it was
/// away: it is kept and read, and the commission stays closed.
#[test]
fn a_pending_result_of_a_closed_commission_is_kept_as_evidence() {
    use Step::{Asker, Close, Result};
    let dir = tempfile::tempdir().unwrap();
    let mut m = Moves::new(dir.path());
    for step in [Asker, Result, Close, Asker] {
        m.take(step);
    }
    let home = &m.cores[0];
    let record = home.obs().consultations[0].clone();
    assert!(matches!(record.state, ConsultationState::Returned { .. }));
    assert_eq!(record.stand(), CommissionState::Done);
    assert_eq!(record.commission.unwrap().returns.len(), 1);
    m.read_all();
    assert_eq!(
        m.read.iter().filter(|r| r.contains("<result 1>")).count(),
        1
    );
    assert_ne!(
        m.cores[0].obs().consultations[0].state,
        ConsultationState::Open
    );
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
