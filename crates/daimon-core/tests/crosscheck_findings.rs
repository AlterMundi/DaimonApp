//! Findings of the cross-check of the final review (2026-12-13;
//! items 1, 4 and 12): an import and its dormant hold are one commit, a
//! publication acknowledgement and its receipts are one commit, an aborted
//! handover keeps its evidence when its commit fails, a consultation keeps
//! its requester's state across an import of the consulted side, and the
//! queue and the home address follow admission order across id spaces.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, ControllerOp, ControllerRefusal, ControllerReply, Request,
};
use daimon_core::engine::ConversationBundle;
use daimon_core::engine::{DORMANT_HOLD, HANDOVER_HOLD, Incoming, WriterYield};
use daimon_core::ids::{ConsultationId, HumanId, OriginalId, RequestId, SessionId};
use daimon_core::model::{
    Audience, Author, ConsultScope, ConsultationState, DeliveryKind, DeliveryState, InputKind,
    ReturnAddress, Surface, Visibility,
};
use daimon_core::provenance::{Born, Provenance};
use daimon_core::{CoreConfig, CoreError, Store};

fn spaced(space: &str) -> CoreConfig {
    CoreConfig {
        id_space: space.into(),
        ..config()
    }
}

fn starts(s: &Sim, sid: &SessionId) -> usize {
    s.started.iter().filter(|(x, _)| x == sid).count()
}

/// Item 1: the imported documents and the dormant hold are written in one
/// commit, before anything is scheduled. Whether the import's commit fails,
/// a commit after it fails, or the process dies right after it, a core
/// reopened from the store starts no worker for the conversation until it
/// is activated; after activation, exactly one.
#[test]
fn an_import_and_its_dormant_hold_are_one_commit_so_a_reopened_core_starts_nothing() {
    for pass in [None, Some(0), Some(1), Some(2)] {
        let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
        let sid = a.conversation("t", "alpha");
        let t = a.t();
        a.core.hold_for_handover(t, &c("t"), "out").unwrap();
        a.say("t", "queued under the hold");
        let bundle = a.core.export_conversation(&c("t")).unwrap();

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut b = Sim::with(spaced("b"), Store::open(&path).unwrap(), caps());
        if let Some(pass) = pass {
            b.core.inject_commit_failures_after(pass, 1);
        }
        let t = b.t();
        let imported = b.core.import_conversation(t, &bundle).is_ok();
        b.drain();
        assert_eq!(starts(&b, &sid), 0, "{pass:?}: started before the flip");
        // The process dies here.
        let now = b.now + 10;
        drop(b);
        let mut b = Sim::reopen(&path, spaced("b"), caps(), now);
        assert_eq!(starts(&b, &sid), 0, "{pass:?}: a reopened core started it");
        if !imported {
            assert!(b.obs().conversations.is_empty(), "{pass:?}: half an import");
            let t = b.t();
            b.core.import_conversation(t, &bundle).unwrap();
            let now = b.now + 10;
            drop(b);
            b = Sim::reopen(&path, spaced("b"), caps(), now);
            assert_eq!(starts(&b, &sid), 0, "{pass:?}: started after the retry");
        }
        assert!(b.core.rest(&c("t")).unwrap().held, "{pass:?}");
        assert!(b.core.verify_conversation(&bundle).unwrap().is_empty());
        let t = b.t();
        b.core.activate_conversation(t, &c("t"), "test").unwrap();
        b.drain();
        assert_eq!(starts(&b, &sid), 1, "{pass:?}: one start after activation");
        let now = b.now + 10;
        drop(b);
        let b = Sim::reopen(&path, spaced("b"), caps(), now);
        assert_eq!(starts(&b, &sid), 1, "{pass:?}: one start after a restart");
    }
}

/// Item 1: a publication acknowledgement and the publication receipts of
/// the originals its delivery covers are one commit: a failed commit
/// leaves neither (and the acknowledgement can be given again), and an
/// acknowledgement never settles an original it does not cover.
#[test]
fn a_publication_acknowledgement_and_its_receipts_are_one_commit() {
    for pass in [0, 1] {
        let mut s = Sim::new();
        let sid = s.conversation("t", "alpha");
        let one = s.say("t", "one");
        s.serve(&sid, "answer one");
        let two = s.say("t", "two");
        s.serve(&sid, "answer two");
        let answer = |s: &Sim, o: &OriginalId| {
            s.obs()
                .deliveries
                .into_iter()
                .find(|d| d.kind == DeliveryKind::Answer && d.covers.contains(o))
                .unwrap()
        };
        let d = answer(&s, &one).id;
        let t = s.t();
        s.core.delivery_sending(t, &d).unwrap();
        s.core.inject_commit_failures_after(pass, 1);
        let mut acked = false;
        for _ in 0..3 {
            let t = s.t();
            if s.core.delivery_published(t, &d, Some("m-1".into())).is_ok() {
                acked = true;
                break;
            }
            // A failed acknowledgement left nothing behind.
            assert!(matches!(
                answer(&s, &one).state,
                DeliveryState::Sending { .. }
            ));
            assert!(s.original(&one).receipts.publication.is_none());
        }
        assert!(acked, "pass {pass}: the acknowledgement was never accepted");
        assert!(matches!(
            answer(&s, &one).state,
            DeliveryState::Published { .. }
        ));
        assert!(
            s.original(&one).receipts.publication.is_some(),
            "pass {pass}: the receipt of the covered original was lost"
        );
        assert!(
            s.original(&two).receipts.publication.is_none(),
            "an acknowledgement settled an original it does not cover"
        );
    }
}

/// Item 1: an aborted handover whose commit fails keeps its holds, its
/// writer evidence and its yield request, so the retry still tells the
/// writer it may write again, and the queued original runs once.
#[test]
fn a_failed_release_keeps_the_writer_evidence_and_the_retry_reclaims_the_writer() {
    for pass in [0, 1, 2] {
        let mut cap = caps();
        cap.external_writer = true;
        let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), cap);
        let sid = a.conversation("t", "alpha");
        let t = a.t();
        a.core.hold_for_handover(t, &c("t"), "handover h1").unwrap();
        a.advance(5);
        let t = a.t();
        a.core.yield_writer(t, &c("t"), "h1").unwrap();
        a.drain();
        a.event(
            &sid,
            AdapterEvent::WriterYielded {
                handover: Some("h1".into()),
                evidence: Some("console: none attached".into()),
            },
        );
        let evidence = Some(WriterYield::Yielded {
            evidence: "console: none attached".into(),
        });
        assert_eq!(a.core.writer_yield(&c("t")).unwrap(), evidence);
        let queued = a.say("t", "waiting for the handover to end");
        a.sent.clear();
        a.core.inject_commit_failures_after(pass, 1);
        let mut released = false;
        for _ in 0..3 {
            let t = a.t();
            let r = a.core.release_handover(t, &c("t"));
            a.drain();
            if r.is_ok() {
                released = true;
                break;
            }
            assert!(a.core.rest(&c("t")).unwrap().held, "pass {pass}");
            assert_eq!(
                a.core.writer_yield(&c("t")).unwrap(),
                evidence,
                "pass {pass}: a failed release lost the writer evidence"
            );
        }
        assert!(released, "pass {pass}");
        assert!(
            a.sent
                .iter()
                .any(|(_, r)| matches!(r, Request::YieldWriter { handover: None })),
            "pass {pass}: the writer was never told it may write again"
        );
        let (_, inputs) = a.take_prepare(&sid).expect("the queued original runs");
        assert_eq!(inputs.iter().filter(|i| i.original == queued).count(), 1);
    }
}

/// Item 1: a retirement whose commit fails leaves the handover exactly as
/// it was (held, not dormant, the writer evidence kept), so the handover
/// can still be aborted and the conversation comes back here.
#[test]
fn a_failed_retirement_leaves_the_handover_as_it_was() {
    for pass in [0, 1, 2] {
        let mut cap = caps();
        cap.external_writer = true;
        let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), cap);
        let sid = a.conversation("t", "alpha");
        let t = a.t();
        a.core.hold_for_handover(t, &c("t"), "handover h1").unwrap();
        a.advance(5);
        let t = a.t();
        a.core.yield_writer(t, &c("t"), "h1").unwrap();
        a.drain();
        a.event(
            &sid,
            AdapterEvent::WriterYielded {
                handover: Some("h1".into()),
                evidence: Some("console: none attached".into()),
            },
        );
        let t = a.t();
        let evidence = a.core.end_writer(t, &c("t")).unwrap();
        a.drain();
        let owners = |a: &Sim| -> Vec<String> {
            a.core
                .holds_of(&c("t"))
                .into_iter()
                .map(|h| h.owner)
                .collect()
        };
        a.core.inject_commit_failures_after(pass, 1);
        let t = a.t();
        if a.core.retire_conversation(t, &c("t"), "moved").is_ok() {
            assert_eq!(owners(&a), vec![DORMANT_HOLD.to_string()], "pass {pass}");
            continue;
        }
        a.drain();
        assert_eq!(
            owners(&a),
            vec![HANDOVER_HOLD.to_string()],
            "pass {pass}: a failed retirement changed the holds"
        );
        assert_eq!(
            a.core.writer_yield(&c("t")).unwrap(),
            Some(evidence.clone()),
            "pass {pass}: a failed retirement lost the writer evidence"
        );
        // Aborted: the conversation stays here and runs again.
        let t = a.t();
        a.core.release_handover(t, &c("t")).unwrap();
        a.drain();
        assert!(owners(&a).is_empty(), "pass {pass}: {:?}", owners(&a));
        assert!(a.started.iter().any(|(s, _)| s == &sid), "pass {pass}");
    }
}

/// Alpha (`c1`) consults Beta (`c2`) from a turn for the human original
/// `ask`. Returns Alpha's session, Beta's session, the human original and
/// the consultation.
fn consult(s: &mut Sim) -> (SessionId, SessionId, OriginalId, ConsultationId) {
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    // Beta's side stays queued until it is released (it is the snapshot).
    let t = s.t();
    s.core.hold_for_handover(t, &c("c2"), "snapshot").unwrap();
    let ask = s.say("c1", "ask beta");
    let (turn, _) = s.start(&alpha);
    s.event(
        &alpha,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op: ControllerOp::Consult {
                to: c("c2"),
                question: "what does beta know?".into(),
                scope: ConsultScope::Arbiter, // one plain answer closes it
                visibility: Visibility::Private,
                project: None,
            },
        },
    );
    assert!(matches!(
        s.take_request(&alpha, |r| matches!(r, Request::Controller { .. })),
        Some(Request::Controller {
            reply: ControllerReply::Ok { .. },
            ..
        })
    ));
    s.complete(&alpha, &turn, "consulting");
    let cid = s.obs().consultations[0].id.clone();
    (alpha, beta, ask, cid)
}

/// Item 4 (decisive): Beta answered and Alpha published its reply with its
/// receipt; then an older snapshot of Beta, taken before the answer, is
/// imported. The consultation is Alpha's: it stays returned with its
/// result, Alpha keeps its reply and receipt, and Beta running the old
/// request again returns nothing to Alpha.
#[test]
fn an_older_snapshot_of_the_consulted_side_never_moves_the_consultation_back() {
    let mut s = Sim::new();
    let (alpha, beta, ask, cid) = consult(&mut s);
    let older = s.core.export_conversation(&c("c2")).unwrap();
    let t = s.t();
    s.core.release_handover(t, &c("c2")).unwrap();
    s.drain();
    s.serve(&beta, "beta knows this");
    let (turn, inputs) = s.start(&alpha);
    assert!(inputs.iter().any(|i| i.text.contains("beta knows this")));
    s.complete(&alpha, &turn, "the final answer");
    let d = s
        .obs()
        .deliveries
        .into_iter()
        .find(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&ask))
        .unwrap();
    let t = s.t();
    s.core.delivery_sending(t, &d.id).unwrap();
    let t = s.t();
    s.core.delivery_published(t, &d.id, None).unwrap();
    let before = s.obs();
    let consultation = before.consultations[0].clone();
    let ConsultationState::Returned { original: ret } = consultation.state.clone() else {
        panic!("not returned: {consultation:?}");
    };
    let receipts = s.original(&ask).receipts;
    assert!(receipts.publication.is_some());

    let t = s.t();
    s.core.hold_for_handover(t, &c("c2"), "back").unwrap();
    let t = s.t();
    s.core.import_conversation(t, &older).unwrap();
    let after = s.obs();
    assert_eq!(
        after.consultations,
        vec![consultation],
        "the import moved Alpha's consultation"
    );
    assert_eq!(s.outcome_of(&ask), "settled");
    assert_eq!(s.original(&ask).receipts, receipts);
    assert_eq!(s.outcome_of(&ret), "settled");
    assert!(s.core.verify_conversation(&older).unwrap().is_empty());

    // Beta runs its old copy of the request again: Alpha gets nothing new.
    let t = s.t();
    s.core.activate_conversation(t, &c("c2"), "test").unwrap();
    s.drain();
    s.serve(&beta, "beta answers again");
    assert!(s.take_prepare(&alpha).is_none(), "a second return");
    assert_eq!(s.obs().consultations[0].id, cid);
    assert_eq!(returns(&s), 1);
}

fn returns(s: &Sim) -> usize {
    s.obs()
        .originals
        .iter()
        .filter(|o| o.conversation == c("c1") && matches!(o.author, Author::Conversation { .. }))
        .count()
}

/// Item 4 (forward merge): the consulted side moved to another core and
/// answered there; when it comes back, its newer part moves the requester's
/// older copy forward: the answer reaches Alpha here, once.
#[test]
fn a_newer_answer_of_the_consulted_side_moves_the_consultation_forward() {
    let mut a = Sim::with(spaced("a"), Store::memory().unwrap(), caps());
    let (alpha, beta, ask, cid) = consult(&mut a);
    let out = a.core.export_conversation(&c("c2")).unwrap();
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &out).unwrap();
    let t = a.t();
    a.core.retire_conversation(t, &c("c2"), "moved").unwrap();
    a.drain();
    let t = b.t();
    b.core.activate_conversation(t, &c("c2"), "test").unwrap();
    b.drain();
    b.boot(&beta);
    b.serve(&beta, "beta answered on b");
    let t = b.t();
    b.core.hold_for_handover(t, &c("c2"), "back").unwrap();
    let back = b.core.export_conversation(&c("c2")).unwrap();
    assert!(
        back.docs["consultation"][&cid.0]["state"]["state"] == "returned",
        "the bundle carries the newer part"
    );
    assert!(matches!(
        a.obs().consultations[0].state,
        ConsultationState::Open
    ));

    let t = a.t();
    a.core.import_conversation(t, &back).unwrap();
    a.drain();
    let consultation = a.obs().consultations[0].clone();
    assert!(
        matches!(consultation.state, ConsultationState::Returned { .. }),
        "{consultation:?}"
    );
    assert_eq!(consultation.result[0].text, "beta answered on b");
    assert!(a.core.verify_conversation(&back).unwrap().is_empty());
    let (turn, inputs) = a.start(&alpha);
    assert_eq!(inputs.len(), 1);
    assert!(inputs[0].text.contains("beta answered on b"), "{inputs:?}");
    a.complete(&alpha, &turn, "the final answer");
    assert_eq!(a.outcome_of(&ask), "settled");
    assert_eq!(a.original(&ask).answers, 1);
    assert_eq!(returns(&a), 1);
}

/// Item 4, requester side (blocking limit (a) of the PR review): Beta
/// answers here while Alpha, the requester, is on another core; Alpha comes
/// back with a bundle taken before that answer reached it. The import keeps
/// Beta's answer and its pending return, verify is clean, and after a
/// restart Alpha receives that answer exactly once.
#[test]
fn an_older_requester_bundle_keeps_the_answer_given_here_and_it_arrives_once_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut a = Sim::with(spaced("a"), Store::open(&path).unwrap(), caps());
    let (alpha, beta, ask, cid) = consult(&mut a);
    let t = a.t();
    a.core.hold_for_handover(t, &c("c1"), "out").unwrap();
    let out = a.core.export_conversation(&c("c1")).unwrap();
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &out).unwrap();
    let t = a.t();
    a.core.retire_conversation(t, &c("c1"), "moved").unwrap();
    let t = b.t();
    b.core.activate_conversation(t, &c("c1"), "test").unwrap();
    b.drain();
    // Beta answers here while Alpha is away: the return waits in Alpha's
    // dormant copy.
    let t = a.t();
    a.core.release_handover(t, &c("c2")).unwrap();
    a.drain();
    a.serve(&beta, "beta knows this");
    assert!(matches!(
        a.obs().consultations[0].state,
        ConsultationState::Returned { .. }
    ));
    // Alpha comes back before that return reached it.
    let t = b.t();
    b.core.hold_for_handover(t, &c("c1"), "back").unwrap();
    let back = b.core.export_conversation(&c("c1")).unwrap();
    assert_eq!(back.docs["consultation"][&cid.0]["state"]["state"], "open");
    let t = a.t();
    a.core.import_conversation(t, &back).unwrap();
    assert!(a.core.verify_conversation(&back).unwrap().is_empty());
    let now = a.now + 10;
    drop(a);
    let mut a = Sim::reopen(&path, spaced("a"), caps(), now);
    let consultation = a.obs().consultations[0].clone();
    assert!(
        matches!(consultation.state, ConsultationState::Returned { .. }),
        "{consultation:?}"
    );
    assert_eq!(consultation.result[0].text, "beta knows this");
    let t = a.t();
    a.core.activate_conversation(t, &c("c1"), "test").unwrap();
    a.drain();
    a.boot(&alpha);
    let (turn, inputs) = a.take_prepare(&alpha).expect("the answer reaches Alpha");
    assert_eq!(inputs.len(), 1);
    assert!(inputs[0].text.contains("beta knows this"), "{inputs:?}");
    a.event(&alpha, AdapterEvent::Prepared { turn: turn.clone() });
    a.complete(&alpha, &turn, "the final answer");
    assert!(a.take_prepare(&alpha).is_none(), "a second return");
    assert_eq!(returns(&a), 1);
    assert_eq!(a.original(&ask).answers, 1);
}

/// Review of #1671: the requester stopped (and resumed) on the other
/// engine before coming back, while the answer was given here. The local
/// closed copy survives, and the incoming revocation merges into it in the
/// same commit: verify is clean, the revocation survives a restart, the
/// answer still arrives once, and its turn cannot send the next hop.
#[test]
fn an_imported_requester_stop_survives_when_the_answer_here_is_ahead() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut a = Sim::with(spaced("a"), Store::open(&path).unwrap(), caps());
    let (alpha, beta, ask, cid) = consult(&mut a);
    let t = a.t();
    a.core.hold_for_handover(t, &c("c1"), "out").unwrap();
    let out = a.core.export_conversation(&c("c1")).unwrap();
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &out).unwrap();
    let t = a.t();
    a.core.retire_conversation(t, &c("c1"), "moved").unwrap();
    let t = b.t();
    b.core.activate_conversation(t, &c("c1"), "test").unwrap();
    b.drain();
    let t = a.t();
    a.core.release_handover(t, &c("c2")).unwrap();
    a.drain();
    a.serve(&beta, "beta knows this");
    // The human stops Alpha on the other engine, then resumes it.
    let t = b.t();
    b.core.stop(t, &c("c1"), &human()).unwrap();
    let t = b.t();
    b.core.resume(t, &c("c1")).unwrap();
    b.drain();
    let t = b.t();
    b.core.hold_for_handover(t, &c("c1"), "back").unwrap();
    let back = b.core.export_conversation(&c("c1")).unwrap();
    assert_eq!(back.docs["consultation"][&cid.0]["state"]["state"], "open");
    assert_eq!(back.docs["consultation"][&cid.0]["chain_revoked"], true);
    // A withdrawal written there merges in the same way.
    let mut docs = back.docs;
    docs.get_mut("consultation")
        .unwrap()
        .get_mut(&cid.0)
        .unwrap()["withdrawn"] = true.into();
    let back = ConversationBundle::new(c("c1"), docs);
    let t = a.t();
    a.core.import_conversation(t, &back).unwrap();
    assert!(a.core.verify_conversation(&back).unwrap().is_empty());
    let now = a.now + 10;
    drop(a);
    let mut a = Sim::reopen(&path, spaced("a"), caps(), now);
    let consultation = a.obs().consultations[0].clone();
    assert!(
        matches!(consultation.state, ConsultationState::Returned { .. }),
        "{consultation:?}"
    );
    assert!(consultation.chain_revoked, "the revocation was lost");
    assert!(consultation.withdrawn, "the withdrawal was lost");
    a.conversation("c3", "alpha");
    let t = a.t();
    a.core
        .set_reachable(t, &c("c1"), vec![c("c2"), c("c3")])
        .unwrap();
    let t = a.t();
    a.core.activate_conversation(t, &c("c1"), "test").unwrap();
    a.drain();
    a.boot(&alpha);
    let (turn, inputs) = a.take_prepare(&alpha).expect("the answer reaches Alpha");
    assert_eq!(inputs.len(), 1);
    assert!(inputs[0].text.contains("beta knows this"), "{inputs:?}");
    a.event(&alpha, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        a.take_request(&alpha, |r| matches!(r, Request::Commit { .. }))
            .is_some()
    );
    a.event(
        &alpha,
        AdapterEvent::ControllerCall {
            call: RequestId::new("next-hop"),
            turn: Some(turn.clone()),
            op: ControllerOp::Consult {
                to: c("c3"),
                question: "next hop".into(),
                scope: ConsultScope::Arbiter, // one plain answer closes it
                visibility: Visibility::Private,
                project: None,
            },
        },
    );
    assert!(matches!(
        a.take_request(&alpha, |r| matches!(r, Request::Controller { .. })),
        Some(Request::Controller {
            reply: ControllerReply::Refused {
                reason: ControllerRefusal::ChainRevoked
            },
            ..
        })
    ));
    a.complete(&alpha, &turn, "the final answer");
    assert!(a.take_prepare(&alpha).is_none(), "a second return");
    assert_eq!(returns(&a), 1);
    assert_eq!(a.original(&ask).answers, 1);
    assert!(
        a.obs().consultations.iter().all(|x| x.to != c("c3")),
        "the stopped chain sent a next hop"
    );
}

/// Follow-up of the review of #1671: a bundle that differs from the local
/// copy only in the consultation's `chain_revoked` bit, or in `withdrawn`
/// (digest rebuilt), is
/// never clean, (a) with both copies open and (b) with an answer returned
/// here ahead of the bundle's open copy. The read changes nothing here.
#[test]
fn verify_reports_a_revocation_only_the_bundle_carries() {
    let marks = ["chain_revoked", "withdrawn"];
    for (answered_here, mark) in [false, true]
        .into_iter()
        .flat_map(|a| marks.map(|m| (a, m)))
    {
        let mut s = Sim::new();
        let (_, beta, _, cid) = consult(&mut s);
        let t = s.t();
        s.core.hold_for_handover(t, &c("c1"), "out").unwrap();
        let clean = s.core.export_conversation(&c("c1")).unwrap();
        if answered_here {
            let t = s.t();
            s.core.release_handover(t, &c("c2")).unwrap();
            s.drain();
            s.serve(&beta, "beta knows this");
        }
        let before = s.obs().consultations;
        assert_eq!(before[0].state != ConsultationState::Open, answered_here);
        assert!(!before[0].chain_revoked);
        assert!(s.core.verify_conversation(&clean).unwrap().is_empty());

        let mut docs = clean.docs;
        let theirs = docs
            .get_mut("consultation")
            .unwrap()
            .get_mut(&cid.0)
            .unwrap();
        assert_eq!(theirs["state"]["state"], "open");
        theirs[mark] = true.into();
        let revoked = ConversationBundle::new(c("c1"), docs);
        assert!(revoked.intact());
        let found = s.core.verify_conversation(&revoked).unwrap();
        assert!(
            found.contains(&format!("consultation {cid} changed")),
            "answered here: {answered_here}, {mark}: {found:?}"
        );
        assert_eq!(s.obs().consultations, before);
    }
}

/// Item 4: two closed copies of a consultation that disagree (another
/// result, or another outcome) are a conflict: verify reports it, and the
/// import is refused with a typed error before the owner changes, nothing
/// written.
#[test]
fn two_disagreeing_closed_copies_of_a_consultation_refuse_the_import() {
    let edits: [fn(&mut serde_json::Value); 2] = [
        |c| {
            c["result"][0]["text"] = "something else".into();
            c["answer"] = "something else".into();
        },
        |c| c["state"]["state"] = "expired".into(),
    ];
    for (n, change) in edits.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let (_, beta, _, cid) = consult(&mut s);
        let t = s.t();
        s.core.release_handover(t, &c("c2")).unwrap();
        s.drain();
        s.serve(&beta, "beta knows this");
        let t = s.t();
        s.core.hold_for_handover(t, &c("c2"), "back").unwrap();
        let mut docs = s.core.export_conversation(&c("c2")).unwrap().docs;
        change(
            docs.get_mut("consultation")
                .unwrap()
                .get_mut(&cid.0)
                .unwrap(),
        );
        let other = ConversationBundle::new(c("c2"), docs);
        let found = s.core.verify_conversation(&other).unwrap();
        assert!(
            found.contains(&format!("consultation {cid} changed")),
            "case {n}: {found:?}"
        );
        let before = s.obs();
        let t = s.t();
        assert!(
            matches!(
                s.core.import_conversation(t, &other),
                Err(CoreError::ConsultationConflict(ref id)) if id == &cid
            ),
            "case {n}"
        );
        assert_eq!(s.obs().consultations, before.consultations, "case {n}");
        let now = s.now + 10;
        drop(s);
        let s = Sim::reopen(&path, config(), caps(), now);
        let holds: Vec<String> = s
            .core
            .holds_of(&c("c2"))
            .into_iter()
            .map(|h| h.owner)
            .collect();
        assert_eq!(holds, vec![HANDOVER_HOLD.to_string()], "case {n}: written");
        assert_eq!(s.obs().consultations, before.consultations, "case {n}");
    }
}

/// Beta moved to core B with Alpha's consultation open and answered there
/// with `authored`; the answer reached Alpha here through the ingress
/// journal as `carried` (text and kept answer; by default what B
/// returned), which keeps no result on the consultation. Returns Alpha's
/// core and Beta's bundle back.
fn answered_across_engines(
    path: &std::path::Path,
    authored: &str,
    carried: Option<(&str, Option<&str>)>,
) -> (Sim, ConversationBundle, ConsultationId) {
    let mut a = Sim::with(spaced("a"), Store::open(path).unwrap(), caps());
    let (_, beta, _, cid) = consult(&mut a);
    let out = a.core.export_conversation(&c("c2")).unwrap();
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &out).unwrap();
    let t = a.t();
    a.core.retire_conversation(t, &c("c2"), "moved").unwrap();
    let t = b.t();
    b.core.activate_conversation(t, &c("c2"), "test").unwrap();
    b.drain();
    b.boot(&beta);
    b.serve(&beta, authored);
    let returned = b
        .obs()
        .originals
        .into_iter()
        .find(|o| o.conversation == c("c1"))
        .expect("the return the journal carries")
        .text;
    let kept = b.obs().consultations[0].answer.clone();
    let (text, answer) = carried.map_or((returned, kept), |(t, a)| {
        (t.to_string(), a.map(str::to_string))
    });
    let t = a.t();
    a.core
        .receive_consultation_return(
            t,
            &cid,
            &Provenance::of(Born::Carried {
                mark: None,
                text: &text,
            })
            .tells(&text),
            answer,
            None,
            daimon_core::model::CommissionState::Done,
        )
        .unwrap()
        .expect("Alpha receives the return");
    a.drain();
    let t = b.t();
    b.core.hold_for_handover(t, &c("c2"), "back").unwrap();
    let back = b.core.export_conversation(&c("c2")).unwrap();
    (a, back, cid)
}

/// Item 4 (round 2): Alpha received Beta's answer through the journal under
/// its own return id; Beta comes back carrying the same answer under
/// another id. The authored answers agree: the import is accepted, verify is
/// clean, and Alpha keeps its one return.
#[test]
fn the_same_answer_under_different_local_ids_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, back, cid) =
        answered_across_engines(&dir.path().join("core.sqlite"), "beta answered on b", None);
    let here = a.obs().consultations[0].state.clone();
    let theirs: ConsultationState =
        serde_json::from_value(back.docs["consultation"][&cid.0]["state"].clone()).unwrap();
    assert_ne!(here, theirs, "the two copies name different return ids");
    let t = a.t();
    a.core.import_conversation(t, &back).unwrap();
    assert!(a.core.verify_conversation(&back).unwrap().is_empty());
    assert_eq!(a.obs().consultations[0].state, here);
    assert_eq!(returns(&a), 1);
}

/// Item 4 (round 2): Alpha received one answer through the journal while
/// Beta's bundle carries a different one for the same consultation. The
/// receipt keeps no result, yet the authored answers are compared: verify
/// reports it, and the import is refused with a conflict, leaving the
/// target's copy here untouched (the store unchanged after a reopen).
#[test]
fn a_different_answer_received_across_engines_is_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let (mut a, back, cid) = answered_across_engines(
        &path,
        "beta answered on b",
        Some(("a different answer", None)),
    );
    let found = a.core.verify_conversation(&back).unwrap();
    assert!(
        found.contains(&format!("consultation {cid} changed")),
        "{found:?}"
    );
    let before = a.core.export_conversation(&c("c2")).unwrap();
    let t = a.t();
    assert!(matches!(
        a.core.import_conversation(t, &back),
        Err(CoreError::ConsultationConflict(ref id)) if id == &cid
    ));
    let now = a.now + 10;
    drop(a);
    let a = Sim::reopen(&path, spaced("a"), caps(), now);
    assert_eq!(a.core.export_conversation(&c("c2")).unwrap(), before);
    let holds: Vec<String> = a
        .core
        .holds_of(&c("c2"))
        .into_iter()
        .map(|h| h.owner)
        .collect();
    assert_eq!(holds, vec![DORMANT_HOLD.to_string()]);
    assert_eq!(returns(&a), 1);
}

/// What a return appends before the human's corrections.
const CORRECTIONS: &str = "\n\nSince the question, the human also wrote: ";

/// Refuses `back` with a conflict and leaves the target's copy here as it
/// was, also in the store after a reopen.
fn refused_untouched(
    mut a: Sim,
    path: &std::path::Path,
    back: &ConversationBundle,
    cid: &ConsultationId,
) {
    let found = a.core.verify_conversation(back).unwrap();
    assert!(
        found.contains(&format!("consultation {cid} changed")),
        "{found:?}"
    );
    let before = a.core.export_conversation(&c("c2")).unwrap();
    let t = a.t();
    assert!(matches!(
        a.core.import_conversation(t, back),
        Err(CoreError::ConsultationConflict(ref id)) if id == cid
    ));
    let now = a.now + 10;
    drop(a);
    let a = Sim::reopen(path, spaced("a"), caps(), now);
    assert_eq!(a.core.export_conversation(&c("c2")).unwrap(), before);
    assert_eq!(returns(&a), 1);
}

/// Item 4 (round 3): two answers the author wrote identically up to the
/// corrections phrase and differently after it are different answers: the
/// answer kept with each copy (before any correction is appended) is
/// compared, never a split of the text.
#[test]
fn answers_differing_after_the_corrections_phrase_are_a_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let ours = format!("the answer{CORRECTIONS}written by the author, one way");
    let theirs = format!("the answer{CORRECTIONS}written by the author, another way");
    let (a, back, cid) =
        answered_across_engines(&path, &theirs, Some((ours.as_str(), Some(ours.as_str()))));
    refused_untouched(a, &path, &back, &cid);
}

/// Item 4 (round 3): the same authored answer, carried with different
/// corrections appended (the other engine's return carried the human's
/// corrections there), is the same answer: accepted, verify clean.
#[test]
fn the_same_authored_answer_with_different_corrections_is_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let carried = format!("beta answered on b{CORRECTIONS}«a correction made there»");
    let (mut a, back, cid) = answered_across_engines(
        &dir.path().join("core.sqlite"),
        "beta answered on b",
        Some((carried.as_str(), Some("beta answered on b"))),
    );
    assert_eq!(
        a.obs().consultations[0].answer.as_deref(),
        Some("beta answered on b")
    );
    let t = a.t();
    a.core.import_conversation(t, &back).unwrap();
    assert!(a.core.verify_conversation(&back).unwrap().is_empty());
    assert_eq!(a.obs().consultations[0].id, cid);
    assert_eq!(returns(&a), 1);
}

fn receive(s: &mut Sim, text: &str, surface: Surface, audience: Audience) -> OriginalId {
    let t = s.t();
    let r = s
        .core
        .receive(
            t,
            Incoming {
                conversation: c("t"),
                author: human(),
                surface,
                kind: InputKind::Text,
                text: text.into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface,
                    conversation: format!("t@{surface:?}"),
                    message: Some(text.into()),
                },
                audience,
                dedup: Some(format!("after-the-move-{text}")),
                envelope: None,
                wake: daimon_core::model::WakeClass::Evidence,
            },
        )
        .unwrap();
    s.drain();
    r.original
}

/// A conversation admitted two originals on a core whose ids sort after the
/// next core's ("o-o..." against "o-n..."), moved, and admitted a third
/// there, from another surface and for another audience.
fn moved_across_id_spaces() -> (Sim, SessionId, [OriginalId; 3]) {
    let mut old = Sim::with(spaced("o"), Store::memory().unwrap(), caps());
    let sid = old.conversation("t", "alpha");
    let t = old.t();
    old.core.hold_for_handover(t, &c("t"), "out").unwrap();
    let first = old.say("t", "first");
    let second = old.say("t", "second");
    let bundle = old.core.export_conversation(&c("t")).unwrap();
    let mut new = Sim::with(spaced("n"), Store::memory().unwrap(), caps());
    new.now = old.now + 1_000;
    let t = new.t();
    new.core.import_conversation(t, &bundle).unwrap();
    let t = new.t();
    new.core.activate_conversation(t, &c("t"), "test").unwrap();
    new.drain();
    let third = receive(
        &mut new,
        "third",
        Surface::Web,
        Audience::Human {
            id: HumanId::new("200"),
        },
    );
    assert!(
        third < first,
        "the id order must disagree with admission order"
    );
    (new, sid, [first, second, third])
}

/// Item 12: the queue runs in admission order across id spaces, keeping
/// one audience per turn.
#[test]
fn the_queue_runs_in_admission_order_across_id_spaces() {
    let (mut s, sid, [first, second, third]) = moved_across_id_spaces();
    s.boot(&sid);
    let (turn, inputs) = s.start(&sid);
    let order: Vec<OriginalId> = inputs.iter().map(|i| i.original.clone()).collect();
    assert_eq!(order, vec![first, second], "not in admission order");
    s.complete(&sid, &turn, "one and two");
    let (_, inputs) = s.start(&sid);
    let order: Vec<OriginalId> = inputs.iter().map(|i| i.original.clone()).collect();
    assert_eq!(order, vec![third]);
}

/// Item 12: the conversation's next notice goes to the surface of its
/// latest admitted human original, not to the one whose id sorts last.
#[test]
fn the_next_notice_goes_to_the_latest_admitted_surface_across_id_spaces() {
    let (mut s, _, _) = moved_across_id_spaces();
    let t = s.t();
    s.core.stop(t, &c("t"), &human()).unwrap();
    let notice = s
        .obs()
        .deliveries
        .into_iter()
        .find(|d| d.kind == DeliveryKind::Notice && d.text.starts_with("Stopped"))
        .expect("the stop is confirmed with a notice");
    assert_eq!(notice.destination.surface, Surface::Web);
    assert_eq!(notice.destination.conversation, "t@Web");
}
