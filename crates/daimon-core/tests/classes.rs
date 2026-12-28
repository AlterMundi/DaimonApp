//! One core-level regression test per failure class F1-F16 (core-spec
//! A.2, A.2.1; §7.5). Each test names its class and the core rule it holds.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::budget::{Permit, SurfaceBudget, WriteKind};
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, ControllerOp, ControllerRefusal, ControllerReply, Descriptor,
    ProbeResult, Request,
};
use daimon_core::ids::{HarnessName, HumanId, Timestamp};
use daimon_core::model::{
    Attachment, Audience, Author, ConsultScope, DeliveryKind, Embodiment, InputKind, RefusalReason,
    ResultPart, Surface, TurnResult, Visibility,
};
use daimon_core::{CoreConfig, Store};

/// F1 captured epoch: stopping and resuming one conversation captures and
/// retires nothing; module work elsewhere goes on, and the stopped one
/// serves again after resume.
#[test]
fn f1_no_captured_epoch() {
    let mut s = Sim::new();
    let s1 = s.conversation("c1", "alpha");
    let s2 = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    let beat = s.module("c2", "heartbeat while c1 is stopped");
    s.serve(&s2, "ok");
    assert_eq!(s.outcome_of(&beat), "settled");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let beat1 = s.module("c1", "heartbeat after resume");
    s.serve(&s1, "ok");
    assert_eq!(s.outcome_of(&beat1), "settled");
}

/// F2 harness-specific ownership: module work is owned by the conversation,
/// whatever harness serves it; no identifier carries a harness name.
#[test]
fn f2_ownership_is_not_harness_specific() {
    let mut s = Sim::new();
    let a = s.conversation("c1", "alpha");
    let b = s.conversation("c2", "beta");
    assert!(!a.as_str().contains("alpha") && !b.as_str().contains("beta"));
    let x = s.module("c1", "heartbeat");
    let y = s.module("c2", "heartbeat");
    s.serve(&a, "ok");
    s.serve(&b, "ok");
    assert_eq!(s.outcome_of(&x), "settled");
    assert_eq!(s.outcome_of(&y), "settled");
}

/// F3 cross-provider fallback: a quota refusal keeps the original on the
/// same session; nothing selects another harness.
#[test]
fn f3_quota_never_changes_provider() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let id = s.say("c1", "work");
    let (turn, _) = s.take_prepare(&sid).unwrap();
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Quota,
            reset: Some(Timestamp(s.now + 200)),
        },
    );
    assert_eq!(s.outcome_of(&id), "retained_unsent");
    let starts_before = s.started.len();
    s.advance(300);
    assert_eq!(
        s.started.len(),
        starts_before,
        "no other worker was started"
    );
    s.serve(&sid, "done");
    assert_eq!(s.outcome_of(&id), "settled");
    let conv = &s.obs().conversations[0];
    assert_eq!(conv.harness.as_deref(), Some("alpha"));
    assert_eq!(conv.revision, 1);
}

/// F4 global stop: a stop interrupts one conversation's turn only.
#[test]
fn f4_stop_is_per_conversation() {
    let mut s = Sim::new();
    let s1 = s.conversation("c1", "alpha");
    let s2 = s.conversation("c2", "alpha");
    s.say("c1", "one");
    s.say("c2", "two");
    let (t1, _) = s.start(&s1);
    let (t2, _) = s.start(&s2);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(
        s.take_request(
            &s1,
            |r| matches!(r, Request::Interrupt { turn } if turn == &t1)
        )
        .is_some()
    );
    assert!(
        s.take_request(&s2, |r| matches!(r, Request::Interrupt { .. }))
            .is_none()
    );
    s.complete(&s2, &t2, "two done");
    assert!(
        s.obs()
            .turns
            .iter()
            .any(|t| t.id == t2 && t.result.is_some())
    );
}

/// F5 per-harness entry paths: one admission for every surface and harness.
#[test]
fn f5_one_admission() {
    let mut s = Sim::new();
    let a = s.conversation("c1", "alpha");
    let b = s.conversation("c2", "beta");
    for (conv, sid) in [("c1", &a), ("c2", &b)] {
        for surface in [Surface::Telegram, Surface::Web, Surface::Matrix] {
            let id = s.say_as(
                conv,
                "hello",
                surface,
                InputKind::Text,
                human(),
                Audience::Everyone,
            );
            let (turn, inputs) = s.start(sid);
            assert_eq!(inputs.len(), 1);
            s.complete(sid, &turn, "hi");
            assert_eq!(s.outcome_of(&id), "settled", "{surface:?} on {conv}");
        }
    }
}

/// F6 controller only inside turns: the session's capability works outside
/// a turn and is refused once the session's revision changes.
#[test]
fn f6_controller_outside_turns() {
    let mut s = Sim::new();
    s.conversation("c1", "alpha");
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let r = s.core.controller(t, &token, ControllerOp::GoalGet).unwrap();
    // (A goal set here would start at once; a read keeps the session idle
    // for the harness change.)
    assert!(matches!(r, ControllerReply::Ok { goal: Some(_), .. }));
    let t = s.t();
    s.core
        .select_harness(t, &c("c1"), HarnessName::new("beta"), Some(human()), None)
        .unwrap();
    let t = s.t();
    let r = s
        .core
        .controller(t, &token, ControllerOp::GoalClear)
        .unwrap();
    assert_eq!(
        r,
        ControllerReply::Refused {
            reason: ControllerRefusal::StaleCapability
        }
    );
}

/// F7 static lists: who may be consulted comes from membership, changed at
/// run time; a member removed is no longer reachable.
#[test]
fn f7_reachability_from_membership() {
    let mut s = Sim::new();
    s.conversation("c1", "alpha");
    s.conversation("c2", "alpha");
    let token = s.core.controller_token(&c("c1")).unwrap();
    let consult = || ControllerOp::Consult {
        to: c("c2"),
        question: "q".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Private,
        project: None,
    };
    let t = s.t();
    assert_eq!(
        s.core.controller(t, &token, consult()).unwrap(),
        ControllerReply::Refused {
            reason: ControllerRefusal::Unreachable
        }
    );
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    let t = s.t();
    assert!(matches!(
        s.core.controller(t, &token, consult()).unwrap(),
        ControllerReply::Ok {
            consultation: Some(_),
            ..
        }
    ));
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![]).unwrap();
    let t = s.t();
    assert_eq!(
        s.core.controller(t, &token, consult()).unwrap(),
        ControllerReply::Refused {
            reason: ControllerRefusal::Unreachable
        }
    );
}

/// F8 per-harness side state: a relocation settles only when the adapter
/// confirms it. A worker that goes away leaves the session where it was, and
/// takes the move with it: one that ends its worker is not asked for ever.
#[test]
fn f8_relocation_needs_confirmation() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let t = s.t();
    s.core.relocate(t, &c("c1"), "/w/new".into()).unwrap();
    s.drain();
    assert_eq!(
        s.obs().conversations[0].relocating_to.as_deref(),
        Some("/w/new")
    );
    s.exit(&sid);
    s.boot(&sid);
    let seen = s.obs().conversations.remove(0);
    assert_eq!(
        (seen.workspace.as_str(), seen.relocating_to),
        ("/w/c1", None)
    );
    let t = s.t();
    s.core.relocate(t, &c("c1"), "/w/new".into()).unwrap();
    s.event(
        &sid,
        AdapterEvent::Relocated {
            workspace: "/w/new".into(),
        },
    );
    assert_eq!(s.obs().conversations[0].workspace, "/w/new");
}

/// F9 harness taken from a default: with no selected harness nothing
/// starts, and the original waits.
#[test]
fn f9_no_default_harness() {
    let mut s = Sim::new();
    let t = s.t();
    s.core
        .create_conversation(
            t,
            daimon_core::engine::NewConversation {
                id: c("c1"),
                owner: "t".into(),
                participants: vec![],
                workspace: "/w".into(),
                embodiment: Embodiment {
                    being: "b".into(),
                    embodiment: "e".into(),
                },
                arbiter: false,
            },
        )
        .unwrap();
    s.drain();
    let id = s.say("c1", "hello");
    assert!(
        s.started.is_empty(),
        "a worker was started without a selected harness"
    );
    assert_eq!(s.outcome_of(&id), "queued");
    let t = s.t();
    assert!(s.core.relocate(t, &c("c1"), "/x".into()).is_err());
}

/// F10 settlement overwritten by a weaker label: a proven
/// `retained_unsent` is never relabeled `uncertain`, whatever comes later.
#[test]
fn f10_proven_fact_never_relabeled() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let id = s.module("c1", "attention return");
    let (turn, _) = s.take_prepare(&sid).unwrap();
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        },
    );
    assert_eq!(s.outcome_of(&id), "retained_unsent");
    // A late, weaker settlement of the same turn changes nothing.
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    s.exit(&sid);
    assert_eq!(s.outcome_of(&id), "retained_unsent");
    let finished = s.obs().turns.into_iter().find(|t| t.id == turn).unwrap();
    assert!(matches!(
        finished.result,
        Some(TurnResult::RefusedBeforeWork { .. })
    ));
    s.boot(&sid);
    s.advance(600);
    s.serve(&sid, "delivered once");
    assert_eq!(s.outcome_of(&id), "settled");
    assert_eq!(s.original(&id).answers, 1);
}

/// F11 module as a synchronous precondition: with a verified binding a turn
/// starts and completes while the identity module is silent; with none,
/// open waits; a refusal fences.
#[test]
fn f11_module_never_on_the_critical_path() {
    let cfg = CoreConfig {
        require_binding: true,
        ..config()
    };
    let mut s = Sim::with(cfg, Store::memory().unwrap(), caps());
    let e = Embodiment {
        being: "b".into(),
        embodiment: "e".into(),
    };
    let sid = s.conversation("c1", "alpha");
    assert_eq!(
        s.obs().conversations[0].native_session,
        None,
        "opened before the first verification"
    );
    let t = s.t();
    s.core.record_binding(t, &e, true).unwrap();
    s.drain();
    s.boot(&sid); // descriptor again is harmless; open now goes out
    let id = s.say("c1", "while the module stalls");
    s.serve(&sid, "done");
    assert_eq!(s.outcome_of(&id), "settled");
    let t = s.t();
    s.core.record_binding(t, &e, false).unwrap();
    s.drain();
    let blocked = s.say("c1", "after refusal");
    assert!(s.take_prepare(&sid).is_none());
    assert_eq!(s.outcome_of(&blocked), "queued");
}

/// F12 retention without a bound: reservations end at any terminal phase,
/// uncertain included, and the outbox stays within its bound.
#[test]
fn f12_bounded_retention() {
    let cfg = CoreConfig {
        outbox_max_rows: 50,
        ..config()
    };
    let mut s = Sim::with(cfg, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    for i in 0..30 {
        s.seq_attachment(i);
        let (turn, _) = s.start(&sid);
        if i % 3 == 0 {
            s.outcome(&sid, &turn, TurnResult::Uncertain);
            let o = s
                .obs()
                .originals
                .into_iter()
                .find(|o| o.outcome == "uncertain")
                .unwrap();
            let t = s.t();
            s.core
                .resolve(t, &o.id, daimon_core::model::ResolveAction::Dismissed)
                .unwrap();
            s.exit(&sid);
            s.boot(&sid);
        } else {
            s.complete(&sid, &turn, "ok");
        }
    }
    assert_eq!(s.core.reserved_attachment_bytes(), 0);
    let t = s.t();
    s.core.compact(t).unwrap();
    assert!(s.core.store().outbox_len().unwrap() <= 50);
}

trait SeqAttachment {
    fn seq_attachment(&mut self, i: u32);
}

impl SeqAttachment for Sim {
    fn seq_attachment(&mut self, i: u32) {
        let t = self.t();
        self.core
            .receive(
                t,
                daimon_core::engine::Incoming {
                    conversation: c("c1"),
                    author: human(),
                    surface: Surface::Telegram,
                    kind: InputKind::File,
                    text: format!("file {i}"),
                    attachments: vec![Attachment {
                        name: "f".into(),
                        media_type: "image/png".into(),
                        bytes: 32 << 20,
                        digest: format!("d{i}"),
                        kept_at: None,
                    }],
                    return_address: daimon_core::model::ReturnAddress {
                        surface: Surface::Telegram,
                        conversation: "c1".into(),
                        message: Some(format!("m{i}")),
                    },
                    audience: Audience::Everyone,
                    dedup: Some(format!("f{i}")),
                    envelope: None,
                    wake: daimon_core::model::WakeClass::Evidence,
                },
            )
            .unwrap();
        self.drain();
    }
}

/// F13 steer eligibility per kind, harness and mode: one rule for every
/// input kind.
#[test]
fn f13_one_steer_rule() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    let (turn, _) = s.start(&sid);
    let kinds = [
        InputKind::Text,
        InputKind::QuotedReply { quoted: "q".into() },
        InputKind::VoiceTranscript,
        InputKind::File,
    ];
    for kind in kinds {
        s.say_as(
            "c1",
            "more",
            Surface::Telegram,
            kind.clone(),
            human(),
            Audience::Everyone,
        );
        let steer = s.take_request(&sid, |r| matches!(r, Request::Steer { .. }));
        assert!(
            matches!(steer, Some(Request::Steer { turn: ref t, .. }) if t == &turn),
            "{kind:?} was not offered"
        );
    }
}

/// F14 answer target recomputed per path: each covered original is
/// answered on its own surface; audiences see only their part; a return
/// is answered at the human original's place.
#[test]
fn f14_answer_from_the_originals() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "busy");
    let (t0, _) = s.start(&sid);
    let tg = s.say_as(
        "c1",
        "telegram",
        Surface::Telegram,
        InputKind::Text,
        human(),
        Audience::Everyone,
    );
    let web = s.say_as(
        "c1",
        "web",
        Surface::Web,
        InputKind::Text,
        human(),
        Audience::Everyone,
    );
    let private = s.say_as(
        "c1",
        "for seven",
        Surface::Web,
        InputKind::Text,
        human(),
        Audience::Human {
            id: HumanId::new("7"),
        },
    );
    // Decline the steers so the queued ones are covered by later turns.
    while let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    {
        s.event(
            &sid,
            AdapterEvent::Steered {
                attempt: input.attempt,
                ack: daimon_core::contract::SteerAck::Declined,
                unread: false,
            },
        );
    }
    s.complete(&sid, &t0, "first");
    // One audience and one destination per turn (SabioAstra r3 #1797-3):
    // the two public originals each in its own, the private one on its own.
    for public in [&tg, &web] {
        let (t1, inputs) = s.start(&sid);
        assert_eq!(
            inputs
                .iter()
                .map(|i| i.original.clone())
                .collect::<Vec<_>>(),
            vec![public.clone()]
        );
        s.outcome(
            &sid,
            &t1,
            TurnResult::Completed {
                parts: vec![
                    ResultPart {
                        text: "for all".into(),
                        audience: None,
                    },
                    ResultPart {
                        text: "for 7 only".into(),
                        audience: Some(Audience::Human {
                            id: HumanId::new("7"),
                        }),
                    },
                ],
                files: Vec::new(),
            },
        );
    }
    let (t2, inputs) = s.start(&sid);
    assert_eq!(
        inputs
            .iter()
            .map(|i| i.original.clone())
            .collect::<Vec<_>>(),
        vec![private.clone()]
    );
    s.outcome(
        &sid,
        &t2,
        TurnResult::Completed {
            parts: vec![
                ResultPart {
                    text: "public part".into(),
                    audience: None,
                },
                ResultPart {
                    text: "seven's part".into(),
                    audience: Some(Audience::Human {
                        id: HumanId::new("7"),
                    }),
                },
            ],
            files: Vec::new(),
        },
    );
    let o = s.obs();
    let of = |id| {
        o.deliveries
            .iter()
            .filter(|d| d.kind == DeliveryKind::Answer && d.covers.contains(id))
            .collect::<Vec<_>>()
    };
    assert!(
        of(&tg)
            .iter()
            .all(|d| d.destination.surface == Surface::Telegram)
    );
    assert!(
        of(&web)
            .iter()
            .all(|d| d.destination.surface == Surface::Web)
    );
    assert!(
        of(&tg)
            .iter()
            .chain(of(&web).iter())
            .all(|d| d.text != "for 7 only"),
        "a private part reached everyone"
    );
    assert!(of(&private).iter().any(|d| d.text == "seven's part"));
    for id in [&tg, &web, &private] {
        assert_eq!(s.original(id).answers, 1);
    }
}

/// F15 shared surface budget: projections at saturation never delay a
/// reply; a rate limit stops every writer.
#[test]
fn f15_replies_before_projections() {
    let mut b = SurfaceBudget::new(1_000, 10, 3);
    let t = Timestamp(0);
    let mut granted = 0;
    for i in 0..50 {
        if b.request(
            t,
            &WriteKind::Projection {
                key: format!("card{i}"),
            },
        ) == Permit::Now
        {
            granted += 1;
        }
    }
    assert_eq!(granted, 3, "projections took more than their share");
    for _ in 0..7 {
        assert_eq!(
            b.request(t, &WriteKind::Reply),
            Permit::Now,
            "a reply waited behind projections"
        );
    }
    b.coalesce("card".into(), "one".into());
    b.coalesce("card".into(), "two".into());
    assert_eq!(b.take_projections(), vec![("card".into(), "two".into())]);
    b.rate_limited(Timestamp(5_000));
    assert_eq!(
        b.request(Timestamp(2_000), &WriteKind::Reply),
        Permit::NotBefore(Timestamp(5_000))
    );
}

/// Review of #1777, round 2: projections at their share, then replies, never
/// pass the announced capacity; the places kept for replies stay theirs.
#[test]
fn f15_every_write_counts_against_the_capacity() {
    let mut b = SurfaceBudget::new(1_000, 10, 3);
    let t = Timestamp(0);
    for i in 0..3 {
        let key = format!("card{i}");
        assert_eq!(b.request(t, &WriteKind::Projection { key }), Permit::Now);
    }
    let replies = (0..8)
        .filter(|_| b.request(t, &WriteKind::Reply) == Permit::Now)
        .count();
    assert_eq!(replies, 7, "writes past a capacity of ten");
    assert_eq!(
        b.request(t, &WriteKind::Reply),
        Permit::NotBefore(Timestamp(1_000))
    );
}

/// F16 ambient environment: everything the adapter needs comes in `open`;
/// a harness version change fences the session until `probe` (and, where
/// required, the conformance profile) passes.
#[test]
fn f16_explicit_configuration_and_version_change() {
    let mut cfg = CoreConfig {
        require_conformance: true,
        ..config()
    };
    cfg.adapter.placeholders = vec![("seat_proxy".into(), "placeholder".into())];
    let mut s = Sim::with(cfg, Store::memory().unwrap(), caps());
    let t = s.t();
    s.core.record_conformance(t, "alpha", "v1", "sim").unwrap();
    let sid = s.conversation("c1", "alpha");
    assert!(s.obs().conversations[0].native_session.is_some());
    // The harness is upgraded.
    s.exit(&sid);
    s.version = "v2".into();
    s.boot(&sid);
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Probe))
            .is_some(),
        "no probe after a version change"
    );
    let id = s.say("c1", "during the upgrade");
    assert!(s.take_prepare(&sid).is_none(), "served before probe");
    s.event(
        &sid,
        AdapterEvent::Probed {
            result: ProbeResult {
                healthy: true,
                version: "v2".into(),
                identity: daimon_core::contract::IdentityCheck::Attestation {
                    identity: "b@e".into(),
                },
                quota: None,
                writer_yielded: None,
            },
        },
    );
    assert!(
        s.obs().conversations[0]
            .session_state
            .contains("NeedsConformance")
    );
    let t = s.t();
    s.core.record_conformance(t, "alpha", "v2", "sim").unwrap();
    s.drain();
    let open = s
        .take_request(&sid, |r| matches!(r, Request::Open { .. }))
        .expect("open after the profile run");
    match open {
        Request::Open { config, .. } => assert_eq!(
            config.placeholders,
            vec![("seat_proxy".to_string(), "placeholder".to_string())]
        ),
        _ => unreachable!(),
    }
    s.event(
        &sid,
        AdapterEvent::Opened {
            native_session: "n".into(),
            identity: daimon_core::contract::IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            recovered: vec![],
        },
    );
    s.serve(&sid, "ok");
    assert_eq!(s.outcome_of(&id), "settled");
    // An incompatible contract major is refused.
    let mut s = Sim::new();
    let sid = s.conversation("c2", "alpha");
    s.exit(&sid);
    s.event(
        &sid,
        AdapterEvent::Descriptor {
            descriptor: Descriptor {
                contract: daimon_core::contract::ContractVersion {
                    major: CONTRACT_VERSION.major + 1,
                    minor: 0,
                },
                harness: "alpha".into(),
                version: "1".into(),
                profile: "p".into(),
                capabilities: caps(),
            },
        },
    );
    assert!(
        s.obs().conversations[0]
            .session_state
            .contains("IncompatibleContract")
    );
    assert!(s.ended.contains(&sid));
    let _ = Author::Core;
}
