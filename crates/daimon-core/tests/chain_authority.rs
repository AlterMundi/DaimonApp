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
                project: None,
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

fn tribe_member() -> Author {
    Author::Human {
        id: daimon_core::ids::HumanId::new(daimon_core::model::TRIBE_MEMBER),
    }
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

/// The continuation of the current goal; its turn. A goal set on an idle
/// conversation goes on in the core's own turn at once (no stop hook is to
/// come); otherwise the harness's stop hook asks for it.
fn continuation(s: &mut Sim, sid: &SessionId, revision: u64) -> TurnId {
    if let Some((turn, _)) = s.take_prepare(sid) {
        s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
        assert!(
            s.take_request(sid, |r| matches!(r, Request::Commit { .. }))
                .is_some()
        );
        return turn;
    }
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
    // Beta's goal, set on an idle conversation, goes on at once.
    let (own, _) = s.start(&beta);
    s.complete(&beta, &own, "Beta's own step");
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
        project: None,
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
        project: None,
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
            tribe_member(),
            "{legacy}: whose words it was asked on"
        );
    }
}

/// Alpha, Beta and Gamma on a store file, for an upgrade in between.
fn rig_at(path: &std::path::Path) -> (Sim, SessionId, SessionId) {
    let mut s = Sim::with(
        common::config(),
        daimon_core::Store::open(path).unwrap(),
        common::caps(),
    );
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    s.conversation("c3", "alpha");
    let t = s.t();
    s.core
        .set_reachable(t, &c("c1"), vec![c("c2"), c("c3")])
        .unwrap();
    (s, alpha, beta)
}

/// Rewrites a kept original as an earlier release kept a Tribu mention:
/// under the paired human's identifier, on Matrix, under a `tribu:` key,
/// presumed. The consultations that release opened for it keep it as their
/// human original.
fn as_earlier_mention(path: &std::path::Path, id: &daimon_core::ids::OriginalId) {
    use daimon_core::model::{AuthorEvidence, SurfaceEnvelope};
    let conn = rusqlite::Connection::open(path).unwrap();
    let body: String = conn
        .query_row(
            "SELECT body FROM docs WHERE kind = 'original' AND id = ?1",
            [id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&body).unwrap();
    v["surface"] = serde_json::json!("matrix");
    v["dedup"] = serde_json::json!("tribu:legacy");
    v["envelope"] =
        serde_json::to_value(SurfaceEnvelope::author(AuthorEvidence::Presumed)).unwrap();
    conn.execute(
        "UPDATE docs SET body = ?1 WHERE kind = 'original' AND id = ?2",
        rusqlite::params![v.to_string(), id.as_str()],
    )
    .unwrap();
}

/// A consultation an earlier release opened from a Tribu mention, still open
/// across the upgrade: its return keeps its link and delivery, but the next
/// hop inherits no human authority (no human original, the conversation's),
/// and the paired human's later message is never taken for a correction of
/// the member's question. The genuine chain keeps the human's authority
/// (`a_result_turn_sends_the_next_hop_under_the_human_order`).
#[test]
fn a_consultation_an_earlier_release_opened_for_a_mention_gives_no_authority() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let (mut s, alpha, beta) = rig_at(&path);
    let mention = s.say("c1", "@daimon ask Beta");
    let (turn, _) = s.start(&alpha);
    let first = opened(&consult(&mut s, &alpha, &turn, "c2"));
    s.complete(&alpha, &turn, "asking Beta");
    let now = s.now + 10;
    drop(s);
    as_earlier_mention(&path, &mention);
    let mut s = Sim::reopen(&path, common::config(), common::caps(), now);
    s.boot(&alpha);
    s.boot(&beta);
    assert_eq!(consultation(&s, &first).original, Some(mention));
    s.say("c1", "paired words later");
    s.serve(&alpha, "ok");
    s.serve(&beta, "Beta's part");
    let (ret, inputs) = s.start(&alpha);
    let returned = inputs
        .iter()
        .find(|i| i.text.contains("Beta's part"))
        .unwrap_or_else(|| panic!("no return: {inputs:?}"));
    assert!(
        !returned.text.contains("Since the question"),
        "{}",
        returned.text
    );
    let next = opened(&consult(&mut s, &alpha, &ret, "c3"));
    let next = consultation(&s, &next);
    assert_eq!(next.original, None);
    assert_eq!(next.effective_author, tribe_member());
}

/// While the paired human's question is consulted, a Tribu mention kept
/// under their identifier, in the same place, is never one of their
/// corrections; their own later message is.
#[test]
fn a_mention_is_never_a_correction_of_the_humans_question() {
    use daimon_core::engine::Incoming;
    use daimon_core::model::{
        Audience, AuthorEvidence, InputKind, ReturnAddress, Surface, SurfaceEnvelope, WakeClass,
    };
    let (mut s, alpha, beta) = rig();
    s.say("c1", "ask Beta about the release");
    let (turn, _) = s.start(&alpha);
    opened(&consult(&mut s, &alpha, &turn, "c2"));
    s.complete(&alpha, &turn, "asking Beta");
    let t = s.t();
    s.core
        .receive(
            t,
            Incoming {
                conversation: c("c1"),
                author: human(),
                surface: Surface::Matrix,
                kind: InputKind::Text,
                text: "member words".into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: "c1@Telegram".into(),
                    message: None,
                },
                audience: Audience::Everyone,
                dedup: Some("tribu:9".into()),
                envelope: Some(SurfaceEnvelope::author(AuthorEvidence::Presumed)),
                wake: WakeClass::Evidence,
            },
        )
        .unwrap();
    s.drain();
    s.serve(&alpha, "ok");
    s.say("c1", "and for all topics");
    s.serve(&alpha, "ok");
    s.serve(&beta, "Beta's part");
    let (_, inputs) = s.start(&alpha);
    let returned = inputs
        .iter()
        .find(|i| i.text.contains("Beta's part"))
        .unwrap_or_else(|| panic!("no return: {inputs:?}"));
    assert!(
        returned.text.contains("«and for all topics»"),
        "{}",
        returned.text
    );
    assert!(!returned.text.contains("member words"), "{}", returned.text);
}

/// Where the owner described the paired human, another person's message
/// gives a consultation no human authority (`human_authority`): it consults
/// as the conversation, and its return gives the next hop none either. The
/// paired human's message keeps theirs.
#[test]
fn another_person_gives_a_consultation_no_human_authority() {
    use daimon_core::contract::{BaseContext, ClientIdentifier, PairedHuman};
    use daimon_core::ids::HumanId;
    use daimon_core::model::{Audience, InputKind, Surface};
    let mut config = common::config();
    config.adapter.base_context = Some(BaseContext {
        human: Some(Box::new(PairedHuman {
            name: None,
            identifiers: vec![ClientIdentifier {
                client: "telegram".into(),
                id: "100".into(),
            }],
        })),
        ..BaseContext::default()
    });
    for (author, paired) in [
        (
            Author::Human {
                id: HumanId::new("200"),
            },
            false,
        ),
        (human(), true),
    ] {
        let mut s = Sim::with(
            config.clone(),
            daimon_core::Store::memory().unwrap(),
            common::caps(),
        );
        let alpha = s.conversation("c1", "alpha");
        let beta = s.conversation("c2", "alpha");
        s.conversation("c3", "alpha");
        let t = s.t();
        s.core
            .set_reachable(t, &c("c1"), vec![c("c2"), c("c3")])
            .unwrap();
        let said = s.say_as(
            "c1",
            "ask Beta",
            Surface::Telegram,
            InputKind::Text,
            author.clone(),
            Audience::Everyone,
        );
        let (turn, _) = s.start(&alpha);
        let first = opened(&consult(&mut s, &alpha, &turn, "c2"));
        let first = consultation(&s, &first);
        s.complete(&alpha, &turn, "asking Beta");
        assert_eq!(first.original, paired.then(|| said.clone()), "{author:?}");
        s.serve(&beta, "Beta's part");
        let (ret, _) = s.start(&alpha);
        let next = opened(&consult(&mut s, &alpha, &ret, "c3"));
        let next = consultation(&s, &next);
        assert_eq!(next.original, paired.then_some(said), "{author:?}");
        if !paired {
            assert_eq!(next.effective_author, author);
        }
    }
}
