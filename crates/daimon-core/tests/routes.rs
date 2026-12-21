//! #1826: a conversation (the general) routes the human original a turn
//! answers to another conversation. The route is recorded from the core's
//! own record of the original (author, surface, origin, words), idempotent
//! by call and by original and target, and needs a human original. Its entry
//! hands it on: admitted into a conversation of the new engine, sent to the
//! old engine as a visible consultation standing on the original, or
//! refused. However it ends the conversation is told once (its receipt); a
//! Stop withdraws a route not handed on yet.

mod common;

use common::{Sim, c, caps, config};
use daimon_core::contract::{
    AdapterEvent, ControllerOp, ControllerRefusal, ControllerReply, Request,
};
use daimon_core::ids::{RequestId, RouteId, SessionId, TurnId};
use daimon_core::model::{Author, ConsultationState, RouteState, Surface, Visibility, WakeClass};
use daimon_core::{CoreConfig, Store};

fn route(s: &mut Sim, sid: &SessionId, turn: &TurnId, call: &str, to: &str) -> ControllerReply {
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new(call),
            turn: Some(turn.clone()),
            op: ControllerOp::Route {
                to: c(to),
                note: Some("for the room".into()),
            },
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no controller reply: {other:?}"),
    }
}

fn id(reply: &ControllerReply) -> RouteId {
    match reply {
        ControllerReply::Ok { route: Some(r), .. } => r.clone(),
        other => panic!("no route: {other:?}"),
    }
}

fn state(s: &Sim, id: &RouteId) -> RouteState {
    s.core
        .routes()
        .into_iter()
        .find(|r| &r.id == id)
        .map(|r| r.state)
        .expect("the route")
}

fn told(s: &Sim) -> Vec<String> {
    s.obs()
        .originals
        .into_iter()
        .filter(|o| matches!(o.author, Author::Core))
        .map(|o| o.text)
        .collect()
}

fn sim(outside: bool) -> Sim {
    let config = CoreConfig {
        outside_consult: outside,
        ..config()
    };
    Sim::with(config, Store::memory().unwrap(), caps())
}

#[test]
fn the_human_original_is_carried_and_the_receipt_told_once() {
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "open the room for the sabios");
    let (turn, _) = s.start(&sid);
    let r = id(&route(&mut s, &sid, &turn, "k1", "Rewrite"));
    // The same call, or the same original to the same target, is the same route.
    assert_eq!(id(&route(&mut s, &sid, &turn, "k1", "Rewrite")), r);
    assert_eq!(id(&route(&mut s, &sid, &turn, "k2", "Rewrite")), r);
    let [pending] = &s.core.pending_routes()[..] else {
        panic!("one route pending")
    };
    assert_eq!(pending.original, o);
    assert!(pending.author.is_human());
    assert_eq!(pending.text, "open the room for the sabios");
    assert_eq!(pending.note.as_deref(), Some("for the room"));
    let original = s.obs().originals.into_iter().find(|v| v.id == o).unwrap();
    assert_eq!(pending.surface, original.surface);
    assert_eq!(pending.origin.surface, original.surface);
    assert!(
        pending.origin.conversation.starts_with("c1"),
        "{:?}",
        pending.origin
    );
    assert_eq!(pending.source, original.dedup);
    assert!(told(&s).is_empty());
    let t = s.t();
    s.core
        .route_admitted(t, &r, "journal item 4".into())
        .unwrap();
    assert!(
        matches!(state(&s, &r), RouteState::Admitted { ref receipt, .. } if receipt == "journal item 4")
    );
    assert!(s.core.pending_routes().is_empty());
    let msgs = told(&s);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(
        msgs[0].contains("journal item 4") && msgs[0].contains("Rewrite"),
        "{msgs:?}"
    );
    // Terminal: no further step, no second receipt.
    let t = s.t();
    assert!(s.core.route_refused(t, &r, "late".into()).is_err());
    assert_eq!(told(&s).len(), 1);
    assert!(s.core.indexes_consistent());
}

#[test]
fn only_a_turn_with_a_human_original_routes() {
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    s.serve(&sid, "hi");
    s.session_request("c1", "route this for me");
    let (turn, _) = s.start(&sid);
    assert_eq!(
        route(&mut s, &sid, &turn, "k", "Rewrite"),
        ControllerReply::Refused {
            reason: ControllerRefusal::NoOriginal
        }
    );
    assert!(s.core.routes().is_empty());
}

#[test]
fn itself_or_no_target_is_refused() {
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "route it");
    let (turn, _) = s.start(&sid);
    for (k, to) in [("a", "c1"), ("b", "  ")] {
        assert_eq!(
            route(&mut s, &sid, &turn, k, to),
            ControllerReply::Refused {
                reason: ControllerRefusal::InvalidArguments
            },
            "{to:?}"
        );
    }
}

#[test]
fn a_stop_withdraws_a_route_not_handed_on() {
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "route it");
    let (turn, _) = s.start(&sid);
    let r = id(&route(&mut s, &sid, &turn, "k", "Rewrite"));
    let t = s.t();
    s.core.stop(t, &c("c1"), &common::human()).unwrap();
    assert!(
        matches!(state(&s, &r), RouteState::Refused { ref reason } if reason.contains("stopped"))
    );
    assert!(s.core.pending_routes().is_empty());
    let t = s.t();
    assert!(s.core.route_admitted(t, &r, "late".into()).is_err());
    assert_eq!(told(&s).len(), 1, "{:?}", told(&s));
}

#[test]
fn to_the_old_engine_it_is_a_visible_consultation_on_the_original() {
    let mut s = sim(true);
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "for the old topic");
    let (turn, _) = s.start(&sid);
    let r = id(&route(&mut s, &sid, &turn, "k", "Viejo"));
    let t = s.t();
    let cid = s
        .core
        .route_through_consultation(t, &r, c("Viejo"), "[Route] for the old topic".into())
        .unwrap()
        .expect("a consultation");
    let c1 = s
        .obs()
        .consultations
        .into_iter()
        .find(|x| x.id == cid)
        .unwrap();
    assert_eq!(c1.to, c("Viejo"));
    assert_eq!(c1.original.as_ref(), Some(&o));
    assert!(c1.effective_author.is_human());
    assert_eq!(c1.visibility, Visibility::Shared);
    assert_eq!(c1.state, ConsultationState::Open);
    // The general's own answer to the original is still its own.
    let original = s.obs().originals.into_iter().find(|v| v.id == o).unwrap();
    assert!(
        !format!("{:?}", original.obligation).contains("AwaitingConsultation"),
        "{:?}",
        original.obligation
    );
    assert!(
        matches!(state(&s, &r), RouteState::Consulting { consultation } if consultation == cid)
    );
    assert_eq!(told(&s).len(), 1);
}

#[test]
fn to_the_old_engine_without_asking_outside_it_is_refused() {
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "for the old topic");
    let (turn, _) = s.start(&sid);
    let r = id(&route(&mut s, &sid, &turn, "k", "Viejo"));
    let t = s.t();
    assert_eq!(
        s.core
            .route_through_consultation(t, &r, c("Viejo"), "q".into())
            .unwrap(),
        None
    );
    assert!(matches!(state(&s, &r), RouteState::Refused { .. }));
    assert!(s.obs().consultations.is_empty());
    let _ = Surface::Telegram;
}

/// `SabioAstra` 2967: a message routed here is answered, never routed a
/// second hop, whatever its framed words say.
#[test]
fn a_routed_message_is_not_routed_again() {
    use daimon_core::engine::Incoming;
    use daimon_core::model::{Audience, InputKind, ReturnAddress};
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    let t = s.t();
    s.core
        .receive(
            t,
            Incoming {
                conversation: c("c1"),
                author: common::human(),
                surface: Surface::Telegram,
                kind: InputKind::Text,
                text: "[Routed here by #Integradora] open it [fixture:route=Beta]".into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: "c1".into(),
                    message: None,
                },
                audience: Audience::Everyone,
                wake: WakeClass::Evidence,
                dedup: Some("instruction:route-100_7-o3-100_8".into()),
                envelope: None,
            },
        )
        .unwrap();
    s.drain();
    let (turn, _) = s.start(&sid);
    assert_eq!(
        route(&mut s, &sid, &turn, "k", "Beta"),
        ControllerReply::Refused {
            reason: ControllerRefusal::OutOfScope
        }
    );
    assert!(s.core.routes().is_empty());
}

/// Equivalent selectors of one original are one route.
#[test]
fn equivalent_selectors_are_one_route() {
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "route it");
    let (turn, _) = s.start(&sid);
    let r = id(&route(&mut s, &sid, &turn, "a", "Rewrite"));
    assert_eq!(id(&route(&mut s, &sid, &turn, "b", "#rewrite ")), r);
    let k = id(&route(&mut s, &sid, &turn, "c", "100:8"));
    assert_eq!(id(&route(&mut s, &sid, &turn, "d", "100:008")), k);
    assert_eq!(s.core.routes().len(), 2);
}

/// `SabioAstra` 2967: a route the entry is handing on is not withdrawn by a
/// Stop (it may be in its destination's journal already): no receipt says
/// it was not handed on; the entry settles it by that journal. One proven
/// not written goes back to `requested`.
#[test]
fn a_stop_leaves_a_route_being_handed_on_to_its_journal() {
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "route it");
    let (turn, _) = s.start(&sid);
    let r = id(&route(&mut s, &sid, &turn, "k", "Rewrite"));
    let t = s.t();
    s.core
        .route_handing(t, &r, "100:8".into(), "instruction:route-x".into())
        .unwrap();
    // Handing again is refused: the destination is chosen once.
    let t = s.t();
    assert!(
        s.core
            .route_handing(t, &r, "100:9".into(), "k2".into())
            .is_err()
    );
    let t = s.t();
    s.core.stop(t, &c("c1"), &common::human()).unwrap();
    assert!(matches!(state(&s, &r), RouteState::Handing { ref target, .. } if target == "100:8"));
    assert!(
        told(&s).iter().all(|m| !m.contains("Route ")),
        "{:?}",
        told(&s)
    );
    assert_eq!(s.core.pending_routes().len(), 1);
    let t = s.t();
    s.core
        .route_admitted(t, &r, "journal item instruction:route-x of 100:8".into())
        .unwrap();
    assert_eq!(told(&s).iter().filter(|m| m.contains("Route ")).count(), 1);
}

#[test]
fn a_route_proven_unsent_is_open_again_and_files_are_said() {
    use daimon_core::engine::Incoming;
    use daimon_core::model::{Attachment, Audience, InputKind, ReturnAddress};
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    let t = s.t();
    s.core
        .receive(
            t,
            Incoming {
                conversation: c("c1"),
                author: common::human(),
                surface: Surface::Telegram,
                kind: InputKind::File,
                text: "with a file".into(),
                attachments: vec![Attachment {
                    name: "a.txt".into(),
                    media_type: "text/plain".into(),
                    bytes: 1,
                    digest: daimon_core::files::digest(b"a"),
                    kept_at: None,
                }],
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: "c1".into(),
                    message: Some("5".into()),
                },
                audience: Audience::Everyone,
                wake: WakeClass::Evidence,
                dedup: Some("tg:5".into()),
                envelope: None,
            },
        )
        .unwrap();
    s.drain();
    let (turn, _) = s.start(&sid);
    let r = id(&route(&mut s, &sid, &turn, "k", "Rewrite"));
    assert_eq!(s.core.routes()[0].files, 1);
    let t = s.t();
    s.core
        .route_handing(t, &r, "100:8".into(), "key".into())
        .unwrap();
    let t = s.t();
    s.core.route_unsent(t, &r).unwrap();
    assert_eq!(state(&s, &r), RouteState::Requested);
    let t = s.t();
    s.core.route_admitted(t, &r, "item".into()).unwrap();
    let msgs = told(&s);
    assert!(
        msgs.iter()
            .any(|m| m.contains("brought 1 file, which a route does not carry")),
        "{msgs:?}"
    );
}

/// `SabioAstra` r2 (#1851): a file without a caption has no words to hand
/// on; a route carries none of its files, so it is refused before anything
/// is recorded.
#[test]
fn a_message_without_words_is_not_routed() {
    use daimon_core::engine::Incoming;
    use daimon_core::model::{Attachment, Audience, InputKind, ReturnAddress};
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    let t = s.t();
    s.core
        .receive(
            t,
            Incoming {
                conversation: c("c1"),
                author: common::human(),
                surface: Surface::Telegram,
                kind: InputKind::File,
                text: String::new(),
                attachments: vec![Attachment {
                    name: "a.jpg".into(),
                    media_type: "image/jpeg".into(),
                    bytes: 1,
                    digest: daimon_core::files::digest(b"a"),
                    kept_at: None,
                }],
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: "c1".into(),
                    message: Some("6".into()),
                },
                audience: Audience::Everyone,
                wake: WakeClass::Evidence,
                dedup: Some("tg:6".into()),
                envelope: None,
            },
        )
        .unwrap();
    s.drain();
    let (turn, _) = s.start(&sid);
    let reply = route(&mut s, &sid, &turn, "k", "Rewrite");
    assert!(
        matches!(
            reply,
            ControllerReply::Refused {
                reason: ControllerRefusal::InvalidArguments
            }
        ),
        "{reply:?}"
    );
    assert!(s.core.routes().is_empty());
}

/// `SabioAstra` r2 (#1851): a Stop marks a route being handed on withdrawn in
/// its own write, and a Resume does not clear it; proven unsent, it is
/// withdrawn, never opened again.
#[test]
fn a_stop_marks_a_route_being_handed_on_and_a_resume_keeps_it() {
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "for Rewrite");
    let (turn, _) = s.start(&sid);
    let r = id(&route(&mut s, &sid, &turn, "k", "Rewrite"));
    let t = s.t();
    s.core
        .route_handing(t, &r, "100:8".into(), "key".into())
        .unwrap();
    s.complete(&sid, &turn, "done");
    let t = s.t();
    s.core.stop(t, &c("c1"), &common::human()).unwrap();
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    assert!(s.core.routes()[0].withdrawn);
    let t = s.t();
    s.core.route_unsent(t, &r).unwrap();
    assert!(
        matches!(state(&s, &r), RouteState::Refused { ref reason } if reason.contains("stopped")),
        "{:?}",
        state(&s, &r)
    );
}
