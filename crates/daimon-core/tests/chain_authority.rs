//! #1634: a chained handoff keeps the human's authority. A human original
//! that starts a chain (Alpha consults Beta) stays the authority of the turn
//! that delivers Beta's result, so Alpha can send the next hop (to Gamma)
//! without a new human message, attributed to that human; the same for a
//! goal a human set, in its continuations and in their results. Only for
//! that chain: the human's stop, or a withdrawn or changed goal, ends it,
//! in the same write and also after resume.

mod common;

use common::{Sim, c, human};
use daimon_core::contract::{
    AdapterEvent, ContinuationDecision, ControllerOp, ControllerRefusal, ControllerReply, Request,
};
use daimon_core::ids::{ConsultationId, RequestId, SessionId, TurnId};
use daimon_core::model::{Author, ConsultScope, Consultation, Visibility};

/// Alpha `c1`, Beta `c2`, Gamma `c3`; Alpha reaches the other two.
fn rig() -> (Sim, SessionId, SessionId) {
    let mut s = Sim::new();
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    s.conversation("c3", "alpha");
    let t = s.t();
    s.core
        .set_reachable(t, &c("c1"), vec![c("c2"), c("c3")])
        .unwrap();
    (s, alpha, beta)
}

/// Alpha consults `to` from `turn`; the controller's reply.
fn consult(s: &mut Sim, sid: &SessionId, turn: &TurnId, to: &str) -> ControllerReply {
    let call = RequestId::new(format!("k-{}-{to}", turn.0));
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call,
            turn: Some(turn.clone()),
            op: ControllerOp::Consult {
                to: c(to),
                question: format!("hop to {to}"),
                scope: ConsultScope::Conversation,
                visibility: Visibility::Private,
            },
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no controller reply: {other:?}"),
    }
}

fn opened(reply: &ControllerReply) -> ConsultationId {
    match reply {
        ControllerReply::Ok {
            consultation: Some(cid),
            ..
        } => cid.clone(),
        other => panic!("not opened: {other:?}"),
    }
}

fn consultation(s: &Sim, cid: &ConsultationId) -> Consultation {
    s.obs()
        .consultations
        .into_iter()
        .find(|x| &x.id == cid)
        .unwrap()
}

fn to_gamma(s: &Sim) -> usize {
    s.obs()
        .consultations
        .iter()
        .filter(|x| x.to == c("c3"))
        .count()
}

/// Nicolás orders A→B→C: Alpha consults Beta for the human's message; when
/// Beta's result arrives, Alpha sends to Gamma without a new human message,
/// attributed to the human's original order.
#[test]
fn a_result_turn_sends_the_next_hop_under_the_human_order() {
    let (mut s, alpha, beta) = rig();
    let order = s.say("c1", "ask Beta, then take its answer to Gamma");
    let (turn, _) = s.start(&alpha);
    let first = opened(&consult(&mut s, &alpha, &turn, "c2"));
    s.complete(&alpha, &turn, "asking Beta");
    s.serve(&beta, "Beta's part");
    let (ret, inputs) = s.start(&alpha);
    assert!(inputs.iter().any(|i| i.text.contains("Beta's part")));
    let next = opened(&consult(&mut s, &alpha, &ret, "c3"));
    let next = consultation(&s, &next);
    assert_eq!(next.original, Some(order.clone()));
    assert_eq!(next.effective_author, human());
    assert_eq!(consultation(&s, &first).original, Some(order));
}

/// The human stops Alpha after the chain began: Beta's result arrives, the
/// human resumes, and the turn that delivers the result can no longer send
/// the next hop (zero consultations to Gamma). A new human message can.
#[test]
fn the_human_stop_ends_the_chain_also_after_resume() {
    let (mut s, alpha, beta) = rig();
    s.say("c1", "ask Beta, then Gamma");
    let (turn, _) = s.start(&alpha);
    let first = opened(&consult(&mut s, &alpha, &turn, "c2"));
    s.complete(&alpha, &turn, "asking Beta");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(
        consultation(&s, &first).chain_revoked,
        "revoked in the stop's own write"
    );
    s.serve(&beta, "Beta's part, late");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let (ret, inputs) = s.start(&alpha);
    assert!(inputs.iter().any(|i| i.text.contains("Beta's part, late")));
    assert_eq!(
        consult(&mut s, &alpha, &ret, "c3"),
        ControllerReply::Refused {
            reason: ControllerRefusal::ChainRevoked
        }
    );
    assert_eq!(to_gamma(&s), 0);
    s.complete(&alpha, &ret, "the chain ended with the stop");
    // The human's new message authorizes again.
    let again = s.say("c1", "now go to Gamma");
    let (turn, _) = s.start(&alpha);
    let next = opened(&consult(&mut s, &alpha, &turn, "c3"));
    assert_eq!(consultation(&s, &next).original, Some(again));
}

/// A stop while the result is already queued (Beta answered first) ends the
/// chain too.
#[test]
fn a_stop_after_the_result_arrived_ends_the_chain() {
    let (mut s, alpha, beta) = rig();
    s.say("c1", "ask Beta, then Gamma");
    let (turn, _) = s.start(&alpha);
    consult(&mut s, &alpha, &turn, "c2");
    s.complete(&alpha, &turn, "asking Beta");
    s.serve(&beta, "Beta's part");
    // The result's turn was already offered to Alpha's harness; the stop
    // interrupts it before it commits.
    let (offered, _) = s.take_prepare(&alpha).unwrap();
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(
        s.take_request(&alpha, |r| matches!(r, Request::Interrupt { .. }))
            .is_some()
    );
    s.event(&alpha, AdapterEvent::Prepared { turn: offered });
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let (ret, _) = s.start(&alpha);
    assert_eq!(
        consult(&mut s, &alpha, &ret, "c3"),
        ControllerReply::Refused {
            reason: ControllerRefusal::ChainRevoked
        }
    );
    assert_eq!(to_gamma(&s), 0);
}

/// Starts a continuation of the current goal; its turn.
fn continuation(s: &mut Sim, sid: &SessionId, revision: u64) -> TurnId {
    s.event(
        sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new(format!("r{revision}")),
            goal_revision: revision,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Continuation { .. })) {
        Some(Request::Continuation {
            decision: ContinuationDecision::Continue { .. },
            ..
        }) => {}
        other => panic!("no continuation: {other:?}"),
    }
    s.obs()
        .turns
        .into_iter()
        .rev()
        .find(|t| t.continuation)
        .unwrap()
        .id
}

/// A goal the human set: its continuation consults Beta as the human, and
/// the turn delivering Beta's result sends the next hop under the same
/// goal; before this, that turn had no original and was refused.
#[test]
fn a_human_goal_carries_its_authority_through_the_chain() {
    let (mut s, alpha, beta) = rig();
    let t = s.t();
    let goal = s
        .core
        .set_goal(t, &c("c1"), "ask Beta then Gamma".into(), human())
        .unwrap();
    s.drain();
    let turn = continuation(&mut s, &alpha, goal.revision);
    let first = opened(&consult(&mut s, &alpha, &turn, "c2"));
    s.complete(&alpha, &turn, "asking Beta");
    let first = consultation(&s, &first);
    assert_eq!(first.effective_author, human());
    assert_eq!(first.goal_revision, Some(goal.revision));
    s.serve(&beta, "Beta's part");
    let (ret, _) = s.start(&alpha);
    let next = opened(&consult(&mut s, &alpha, &ret, "c3"));
    let next = consultation(&s, &next);
    assert_eq!(next.effective_author, human());
    assert_eq!(next.goal_revision, Some(goal.revision));
}

/// The human replaces the goal while Beta works: the result of the old
/// goal's chain no longer authorizes the next hop.
#[test]
fn a_replaced_goal_ends_the_chain() {
    let (mut s, alpha, beta) = rig();
    let t = s.t();
    let goal = s
        .core
        .set_goal(t, &c("c1"), "ask Beta then Gamma".into(), human())
        .unwrap();
    s.drain();
    let turn = continuation(&mut s, &alpha, goal.revision);
    consult(&mut s, &alpha, &turn, "c2");
    s.complete(&alpha, &turn, "asking Beta");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "something else".into(), human())
        .unwrap();
    s.drain();
    s.serve(&beta, "Beta's part");
    let (ret, _) = s.start(&alpha);
    assert_eq!(
        consult(&mut s, &alpha, &ret, "c3"),
        ControllerReply::Refused {
            reason: ControllerRefusal::ChainRevoked
        }
    );
    assert_eq!(to_gamma(&s), 0);
}

/// No escalation: a goal the conversation set for itself gives its
/// consultations no human authority, and their results none either.
#[test]
fn a_goal_the_conversation_set_carries_no_human_authority() {
    let (mut s, alpha, beta) = rig();
    let t = s.t();
    let goal = s
        .core
        .set_goal(
            t,
            &c("c1"),
            "my own goal".into(),
            Author::Conversation { id: c("c1") },
        )
        .unwrap();
    s.drain();
    let turn = continuation(&mut s, &alpha, goal.revision);
    let first = opened(&consult(&mut s, &alpha, &turn, "c2"));
    s.complete(&alpha, &turn, "asking Beta");
    let first = consultation(&s, &first);
    assert_eq!(first.effective_author, Author::Conversation { id: c("c1") });
    assert_eq!(first.goal_revision, None);
    s.serve(&beta, "Beta's part");
    let (ret, _) = s.start(&alpha);
    // No human authority is needed to consult (2026-12-19): it asks, and
    // carries no human original or goal of a human.
    let next = opened(&consult(&mut s, &alpha, &ret, "c3"));
    let next = consultation(&s, &next);
    assert_eq!((next.original.clone(), next.goal_revision), (None, None));
}

/// Review of #1671: a consultation request that reaches Beta (the
/// question, not an answer) gives Beta no human authority, even when Alpha
/// and Beta both have unrelated human goals at the same revision; Beta's
/// turn for the question cannot consult Gamma. Alpha's own result still can.
#[test]
fn a_consultation_request_lends_no_authority_at_the_destination() {
    let (mut s, alpha, beta) = rig();
    let t = s.t();
    s.core.set_reachable(t, &c("c2"), vec![c("c3")]).unwrap();
    let t = s.t();
    let goal = s
        .core
        .set_goal(t, &c("c1"), "Alpha's goal".into(), human())
        .unwrap();
    let t = s.t();
    let beta_goal = s
        .core
        .set_goal(t, &c("c2"), "Beta's unrelated goal".into(), human())
        .unwrap();
    assert_eq!(goal.revision, beta_goal.revision);
    s.drain();
    let turn = continuation(&mut s, &alpha, goal.revision);
    opened(&consult(&mut s, &alpha, &turn, "c2"));
    s.complete(&alpha, &turn, "asking Beta");
    let (question, inputs) = s.start(&beta);
    assert!(inputs.iter().any(|i| i.text.contains("hop to c2")));
    // It asks (2026-12-19), lending Beta no human authority.
    let hop = opened(&consult(&mut s, &beta, &question, "c3"));
    let hop = consultation(&s, &hop);
    assert_eq!((hop.original.clone(), hop.goal_revision), (None, None));
    s.complete(&beta, &question, "Beta's part");
    let (ret, _) = s.start(&alpha);
    let next = opened(&consult(&mut s, &alpha, &ret, "c3"));
    assert_eq!(consultation(&s, &next).from, c("c1"));
}

/// A call of c's session: with its capability (no turn), or naming a turn.
fn call(
    s: &mut Sim,
    conv: &str,
    sid: &SessionId,
    turn: Option<&TurnId>,
    op: ControllerOp,
) -> ControllerReply {
    if turn.is_none() {
        let token = s.core.controller_token(&c(conv)).unwrap();
        let t = s.t();
        let reply = s.core.controller(t, &token, op).unwrap();
        s.drain();
        return reply;
    }
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k-call"),
            turn: turn.cloned(),
            op,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no controller reply: {other:?}"),
    }
}

fn ask_gamma(scope: ConsultScope) -> ControllerOp {
    ControllerOp::Consult {
        to: c("c3"),
        question: "and you?".into(),
        scope,
        visibility: Visibility::Private,
    }
}

/// While a session answers an arbiter request it neither forwards nor
/// touches a goal, whether its call names the turn, none or an unknown one.
#[test]
fn an_arbiter_request_limits_every_call_of_the_session() {
    let (mut s, alpha, beta) = rig();
    let t = s.t();
    s.core.set_reachable(t, &c("c2"), vec![c("c3")]).unwrap();
    s.say("c1", "let Beta decide");
    let (asking, _) = s.start(&alpha);
    let to_beta = ControllerOp::Consult {
        to: c("c2"),
        question: "decide".into(),
        scope: ConsultScope::Arbiter,
        visibility: Visibility::Private,
    };
    opened(&call(&mut s, "c1", &alpha, Some(&asking), to_beta));
    let (turn, _) = s.start(&beta);
    let unknown = TurnId::new("t-unknown");
    for named in [Some(&turn), None, Some(&unknown)] {
        for op in [
            ask_gamma(ConsultScope::Conversation),
            ControllerOp::GoalSet {
                objective: "mine".into(),
            },
            ControllerOp::GoalClear,
        ] {
            assert_eq!(
                call(&mut s, "c2", &beta, named, op),
                ControllerReply::Refused {
                    reason: ControllerRefusal::OutOfScope
                },
                "{named:?}"
            );
        }
    }
    assert_eq!(to_gamma(&s), 0);
    assert!(s.obs().goals.is_empty());
}

/// A finished human turn gives no authority, neither between turns nor
/// while a later human turn runs after a stop and a resume; that later turn
/// gives its own.
#[test]
fn an_ended_turn_gives_no_authority() {
    let (mut s, alpha, _) = rig();
    s.say("c1", "first");
    let old = s.serve(&alpha, "done");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let stale = ControllerReply::Refused {
        reason: ControllerRefusal::StaleCapability,
    };
    let op = || ask_gamma(ConsultScope::Conversation);
    assert_eq!(call(&mut s, "c1", &alpha, Some(&old), op()), stale);
    let second = s.say("c1", "second");
    let (turn, _) = s.start(&alpha);
    assert_eq!(call(&mut s, "c1", &alpha, Some(&old), op()), stale);
    assert_eq!(to_gamma(&s), 0);
    let cid = opened(&call(&mut s, "c1", &alpha, Some(&turn), op()));
    assert_eq!(consultation(&s, &cid).original, Some(second));
}

/// A Tribu mention (a member of the tribe, never the paired human) gives the
/// turn no human authority: a consultation it opens names no human original
/// and is not attributed to the paired human, also for a mention an earlier
/// entry kept under their identifier.
#[test]
fn a_tribe_member_gives_a_consultation_no_human_authority() {
    use daimon_core::engine::Incoming;
    use daimon_core::ids::HumanId;
    use daimon_core::model::{
        Audience, AuthorEvidence, InputKind, ReturnAddress, Surface, SurfaceEnvelope, TRIBE_MEMBER,
        WakeClass,
    };
    for legacy in [false, true] {
        let (mut s, alpha, _) = rig();
        let (author, envelope) = if legacy {
            (
                human(),
                Some(SurfaceEnvelope::author(AuthorEvidence::Presumed)),
            )
        } else {
            (
                Author::Human {
                    id: HumanId::new(TRIBE_MEMBER),
                },
                None,
            )
        };
        let t = s.t();
        s.core
            .receive(
                t,
                Incoming {
                    conversation: c("c1"),
                    author,
                    surface: Surface::Matrix,
                    kind: InputKind::Text,
                    text: "@daimon ask Beta".into(),
                    attachments: Vec::new(),
                    return_address: ReturnAddress {
                        surface: Surface::Telegram,
                        conversation: "c1".into(),
                        message: None,
                    },
                    audience: Audience::Everyone,
                    dedup: Some("tribu:1".into()),
                    envelope,
                    wake: WakeClass::Evidence,
                },
            )
            .unwrap();
        s.drain();
        let (turn, _) = s.start(&alpha);
        let cid = opened(&consult(&mut s, &alpha, &turn, "c2"));
        let opened = consultation(&s, &cid);
        assert_eq!(opened.original, None, "{legacy}");
        assert_ne!(opened.effective_author, human(), "{legacy}");
        assert_eq!(
            opened.effective_author,
            Author::Conversation { id: c("c1") },
            "{legacy}"
        );
    }
}
