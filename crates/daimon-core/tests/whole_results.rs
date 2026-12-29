//! #1637: a result is retained and delivered whole. A consulted answer far
//! over the old engine's 4,000-character page keeps every character in the
//! store, in the return, across a restart and a move to another core, and in
//! the turn that reads it; a surface without a length limit gets the final
//! answer in one piece. When the harness stopped the answer early, its reason
//! reaches whoever receives the answer, beside the authored text, also when
//! there is no text at all.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, ControllerOp, IdentityCheck, RecoveredTurn, Request, SteerAck,
};
use daimon_core::ids::{AttemptId, HumanId, OriginalId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    Audience, ConsultScope, ConsultationState, Delivery, DeliveryKind, EarlyStop, InputKind,
    InterruptCause, Phase, RefusalReason, ResultPart, ReturnAddress, Surface, TurnResult,
    Visibility,
};
use daimon_core::{CoreConfig, Store};

fn spaced(space: &str) -> CoreConfig {
    CoreConfig {
        id_space: space.into(),
        ..config()
    }
}

/// 300,000 characters, multi-byte, with a mark at the end.
fn long(mark: &str) -> String {
    format!("{}{mark}", "ñandú 🐆 café, ".repeat(20_000))
}

#[test]
fn a_long_consulted_answer_is_whole_at_every_hop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut a = Sim::with(spaced("a"), Store::open(&path).unwrap(), caps());
    let alpha = a.conversation("c1", "alpha");
    let beta = a.conversation("c2", "alpha");
    let t = a.t();
    a.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    let ask = a.say_as(
        "c1",
        "ask beta",
        Surface::Web,
        InputKind::Text,
        human(),
        Audience::Everyone,
    );
    let (turn, _) = a.start(&alpha);
    a.event(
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
    assert!(
        a.take_request(&alpha, |r| matches!(r, Request::Controller { .. }))
            .is_some()
    );
    // Alpha is held before its return can start: it moves with the result.
    let t = a.t();
    a.core.hold_for_handover(t, &c("c1"), "out").unwrap();
    a.complete(&alpha, &turn, "consulting");
    let answer = long("END OF BETA");
    a.serve(&beta, &answer);

    // Stored whole, also after a restart.
    let now = a.now + 10;
    drop(a);
    let a = Sim::reopen(&path, spaced("a"), caps(), now);
    let kept = a.obs().consultations[0].clone();
    assert!(matches!(kept.state, ConsultationState::Returned { .. }));
    assert!(kept.result[0].text == answer, "the stored result was cut");
    assert!(
        kept.answer.as_ref() == Some(&answer),
        "the answer as authored was cut"
    );

    // Exported, imported and read whole by the requester's next turn.
    let bundle = a.core.export_conversation(&c("c1")).unwrap();
    let mut b = Sim::with(spaced("b"), Store::memory().unwrap(), caps());
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    assert!(b.core.verify_conversation(&bundle).unwrap().is_empty());
    let t = b.t();
    b.core.activate_conversation(t, &c("c1"), "test").unwrap();
    b.drain();
    b.boot(&alpha);
    let (turn, inputs) = b.start(&alpha);
    assert!(
        inputs.iter().any(|i| i.text.contains(&answer)),
        "the return was cut"
    );

    // The final answer, on a surface without a length limit.
    let last = long("END OF ALPHA");
    b.complete(&alpha, &turn, &last);
    let delivered: Vec<String> = b
        .obs()
        .deliveries
        .into_iter()
        .filter(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&ask))
        .map(|d| d.text)
        .collect();
    assert_eq!(delivered.len(), 1);
    assert!(delivered[0] == last, "the delivered answer was cut");
}

/// Alpha `c1` consults Beta `c2` for a human's message and ends its turn.
fn consulted(s: &mut Sim) -> (SessionId, SessionId) {
    consulted_for(s, |s| s.say("c1", "ask beta"))
}

/// The same for a message the caller sends to Alpha.
fn consulted_for(s: &mut Sim, ask: impl FnOnce(&mut Sim) -> OriginalId) -> (SessionId, SessionId) {
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    ask(s);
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
    s.complete(&alpha, &turn, "consulting");
    (alpha, beta)
}

fn notices(s: &Sim) -> Vec<Delivery> {
    s.obs()
        .deliveries
        .into_iter()
        .filter(|d| d.kind == DeliveryKind::Notice)
        .collect()
}

/// Review of #1675, point 1: Beta's harness stopped before any text. Alpha's
/// actual next input says so with the reason, and only a limit, never a
/// refusal, is said to have more.
#[test]
fn an_early_stop_without_text_reaches_the_requester_of_a_consultation() {
    for (reason, more) in [("refusal", false), ("max_tokens", true)] {
        let mut s = Sim::new();
        let (alpha, beta) = consulted(&mut s);
        let (turn, _) = s.start(&beta);
        s.stop_early(&beta, &turn, None, (reason, more));
        let kept = s.obs().consultations[0].clone();
        assert!(matches!(kept.state, ConsultationState::Returned { .. }));
        assert_eq!(kept.stopped_early.unwrap().reason, reason);
        assert!(kept.result.is_empty());
        let (_, inputs) = s.start(&alpha);
        assert_eq!(inputs.len(), 1);
        let text = &inputs[0].text;
        assert!(
            text.contains("No answer") && text.contains(reason),
            "{text}"
        );
        assert_eq!(text.contains("continue"), more, "{text}");
    }
}

/// The same with text: the authored answer is kept apart from the status.
#[test]
fn a_consulted_answer_stopped_early_returns_its_text_and_the_status() {
    let mut s = Sim::new();
    let (alpha, beta) = consulted(&mut s);
    let (turn, _) = s.start(&beta);
    s.stop_early(&beta, &turn, Some("Beta's half"), ("max_tokens", true));
    let kept = s.obs().consultations[0].clone();
    assert_eq!(kept.answer.as_deref(), Some("Beta's half"));
    assert_eq!(kept.result.len(), 1);
    let (_, inputs) = s.start(&alpha);
    let text = &inputs[0].text;
    assert!(text.starts_with("Beta's half\n\n[This answer may be incomplete"));
    assert!(text.contains("max_tokens"), "{text}");
}

/// Review of #1675, point 1: a direct human original is not answered by an
/// early stop without text; its human is told why. Also when the outcome is
/// recovered after the worker's end.
#[test]
fn an_early_stop_without_text_leaves_a_human_original_open_with_its_reason() {
    for recovered in [false, true] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        let ask = s.say("c1", "hello");
        let (turn, inputs) = s.start(&sid);
        if recovered {
            s.exit(&sid);
            reopen_with(&mut s, &sid, &turn, &inputs[0].attempt);
        } else {
            s.stop_early(&sid, &turn, None, ("refusal", false));
        }
        let o = s.original(&ask);
        assert!(matches!(o.phase, Phase::Unanswered { .. }), "{:?}", o.phase);
        assert_eq!(o.answers, 0);
        assert!(o.receipts.publication.is_none());
        let told = notices(&s);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].text.contains("(refusal)") && told[0].text.contains("has no answer"));
        assert!(!told[0].text.contains("continue"), "{}", told[0].text);
    }
}

/// The worker comes back with the outcome it could not report.
fn reopen_with(s: &mut Sim, sid: &SessionId, turn: &TurnId, attempt: &AttemptId) {
    s.event(
        sid,
        AdapterEvent::Descriptor {
            descriptor: daimon_core::contract::Descriptor {
                contract: daimon_core::contract::CONTRACT_VERSION,
                harness: "alpha".into(),
                version: "v1".into(),
                profile: "sim".into(),
                capabilities: caps(),
            },
        },
    );
    assert!(s.take_open(sid));
    s.event(
        sid,
        AdapterEvent::Opened {
            native_session: format!("native-{sid}"),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: vec![RecoveredTurn {
                turn: turn.clone(),
                attempts: vec![(attempt.clone(), SteerAck::Incorporated)],
                outcome: Some(TurnResult::completed(Vec::new())),
                stopped_early: Some(EarlyStop {
                    reason: "refusal".into(),
                    can_continue: false,
                    ..EarlyStop::default()
                }),
                given: None,
            }],
        },
    );
}

/// Review of #1675, point 2: the status is a notice of its own, for the
/// audience that received the answer; the authored parts are untouched, and
/// someone who may see no part is not told the reason.
#[test]
fn the_status_goes_only_to_those_who_receive_the_answer() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let only = |id: &str| Audience::Human {
        id: HumanId::new(id),
    };
    let mut ask = |id: &str| {
        s.say_as(
            "c1",
            "a question",
            Surface::Web,
            InputKind::Text,
            human(),
            only(id),
        )
    };
    let (seen, unseen) = (ask("100"), ask("200"));
    let mut turns = 0;
    while let Some((turn, _)) = s.take_prepare(&sid) {
        turns += 1;
        s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
        s.event(
            &sid,
            AdapterEvent::Outcome {
                turn,
                result: TurnResult::Completed {
                    parts: vec![ResultPart {
                        text: "half".into(),
                        audience: Some(only("100")),
                    }],
                    files: Vec::new(),
                },
                ran_tool: None,
                stopped_early: Some(EarlyStop {
                    reason: "max_tokens".into(),
                    can_continue: true,
                    ..EarlyStop::default()
                }),
            },
        );
    }
    assert!(turns > 0);
    let answers: Vec<Delivery> = s
        .obs()
        .deliveries
        .into_iter()
        .filter(|d| d.kind == DeliveryKind::Answer)
        .collect();
    assert_eq!(answers.len(), 1);
    assert_eq!((answers[0].text.as_str(), answers[0].parts), ("half", 1));
    for d in notices(&s) {
        assert_eq!(d.text.contains("max_tokens"), d.covers.contains(&seen));
        assert_eq!(d.covers.contains(&seen), d.audience == only("100"));
    }
    assert_eq!(notices(&s).len(), 2);
    assert!(matches!(
        s.original(&unseen).phase,
        Phase::Unanswered { .. }
    ));
}

/// A message only human 200 may see, then a later public one elsewhere. Its
/// turn is accepted, or only offered.
fn private_then_public(s: &mut Sim, accepted: bool) -> (SessionId, TurnId, OriginalId, AttemptId) {
    let sid = s.conversation("c1", "alpha");
    let only = Audience::Human {
        id: HumanId::new("200"),
    };
    let own = s.say_as(
        "c1",
        "private",
        Surface::Web,
        InputKind::Text,
        human(),
        only,
    );
    let (turn, inputs) = if accepted {
        s.start(&sid)
    } else {
        s.take_prepare(&sid).unwrap()
    };
    s.say("c1", "public");
    (sid, turn, own, inputs[0].attempt.clone())
}

/// Exactly one notice covers the original, for its own audience and at its
/// own return address; nothing that covers it is for everyone.
fn told_in_private(s: &Sim, own: &OriginalId, case: &str) -> Delivery {
    let about: Vec<Delivery> = s
        .obs()
        .deliveries
        .into_iter()
        .filter(|d| d.covers.contains(own))
        .collect();
    assert_eq!(about.len(), 1, "{case}: {about:?}");
    assert_eq!(about[0].kind, DeliveryKind::Notice, "{case}");
    let only = Audience::Human {
        id: HumanId::new("200"),
    };
    assert_eq!(about[0].audience, only, "{case}");
    assert_eq!(about[0].destination.surface, Surface::Web, "{case}");
    about[0].clone()
}

/// Review of #1675, round 2: a private original stopped before any text is
/// told about in private, also when the outcome is recovered.
#[test]
fn a_private_original_without_an_answer_is_told_so_in_private() {
    for recovered in [false, true] {
        let mut s = Sim::new();
        let (sid, turn, own, attempt) = private_then_public(&mut s, true);
        if recovered {
            s.exit(&sid);
            reopen_with(&mut s, &sid, &turn, &attempt);
        } else {
            s.stop_early(&sid, &turn, None, ("refusal", false));
        }
        let told = told_in_private(&s, &own, "refusal");
        assert!(told.text.contains("(refusal)"), "{}", told.text);
        let o = s.original(&own);
        assert!(matches!(o.phase, Phase::Unanswered { .. }), "{:?}", o.phase);
        assert_eq!(o.answers, 0);
    }
}

/// Every other notice about one original keeps its audience too.
#[test]
fn every_notice_about_a_private_original_stays_private() {
    let cases = [
        (
            "not started",
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Quota,
                reset: None,
            },
        ),
        (
            "quota after work",
            TurnResult::interrupted(InterruptCause::QuotaAfterWork { observed_spend: 7 }),
        ),
        ("uncertain", TurnResult::Uncertain),
    ];
    for (case, result) in cases {
        let mut s = Sim::new();
        let (sid, turn, own, _) = private_then_public(&mut s, case != "not started");
        s.outcome(&sid, &turn, result);
        told_in_private(&s, &own, case);
    }
}

/// Review of #1675, round 3: the return of a private question is an
/// original by a conversation, but still private. A quota notice about it
/// goes where the question was asked, not to a later public message's chat.
#[test]
fn a_quota_notice_about_a_private_return_goes_where_the_question_was_asked() {
    let mut s = Sim::new();
    let only = Audience::Human {
        id: HumanId::new("200"),
    };
    let mut question = None;
    let (alpha, beta) = consulted_for(&mut s, |s| {
        let id = s.say_as(
            "c1",
            "ask beta",
            Surface::Web,
            InputKind::Text,
            human(),
            only.clone(),
        );
        question = Some(id.clone());
        id
    });
    s.serve(&beta, "Beta's answer");
    let (turn, inputs) = s.start(&alpha);
    let returned = inputs[0].original.clone();
    assert_ne!(Some(&returned), question.as_ref());
    s.say("c1", "public");
    s.outcome(
        &alpha,
        &turn,
        TurnResult::interrupted(InterruptCause::QuotaAfterWork { observed_spend: 7 }),
    );
    let about = |d: &Delivery| d.covers.contains(&returned);
    let told: Vec<Delivery> = s.obs().deliveries.into_iter().filter(about).collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].kind, DeliveryKind::Notice);
    assert_eq!(told[0].audience, only);
    // What the person can do next, in either language.
    for said in ["Escribime y sigo desde ahí", "Write to me and I go on"] {
        assert!(told[0].text.contains(said), "{}", told[0].text);
    }
    assert_eq!(
        told[0].destination,
        ReturnAddress {
            surface: Surface::Web,
            conversation: "c1@Web".into(),
            message: Some("m1".into()),
        }
    );
    let telegram = s.core.pending_deliveries(Surface::Telegram);
    assert!(!telegram.iter().any(about), "{telegram:?}");
}

/// A turn in which the provider's filter stopped a reply and the harness went
/// on by itself: its answer may be whole, so nothing asks for it again.
#[test]
fn a_filtered_reply_is_told_without_asking_for_it_again() {
    for (text, told) in [
        (
            Some("stub"),
            "[The provider's filter stopped a reply in this turn; the answer may be whole or incomplete.]",
        ),
        (
            None,
            "[No answer: the provider's filter stopped a reply in this turn, and the turn has no text.]",
        ),
    ] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        let own = s.say("c1", "a question");
        let (turn, _) = s.start(&sid);
        s.stop_early(&sid, &turn, text, (EarlyStop::SAFETY_STOPS, false));
        let notes = notices(&s);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].text.contains(told), "{}", notes[0].text);
        for asked in ["continue", "ask again"] {
            assert!(!notes[0].text.contains(asked), "{}", notes[0].text);
        }
        let turns = s.obs().turns;
        let ended = turns.iter().find(|t| t.id == turn).unwrap();
        let stopped = ended.stopped_early.as_ref().unwrap();
        assert_eq!(stopped.reason, "safety_stops");
        let open = matches!(s.original(&own).phase, Phase::Unanswered { .. });
        assert_eq!(open, text.is_none());
    }
}
