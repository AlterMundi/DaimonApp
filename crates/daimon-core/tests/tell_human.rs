//! `tell_human` (contract 1.14, #1823 P10): the internal reaction of an
//! attention turn tells the conversation's human, on its home surface. One
//! notice per (conversation, key), reserved as a pending delivery in the
//! call's own commit; a post whose receipt was lost is uncertain and never
//! posted again; only a turn carrying attention originals may call it, and
//! only within its bounds.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, CONTRACT_VERSION, ContractVersion, ControllerOp, ControllerRefusal,
    ControllerReply, Request,
};
use daimon_core::engine::tell::{MAX_TELL_KEY, MAX_TELL_TEXT, PER_HOUR, PER_TURN};
use daimon_core::ids::{DeliveryId, RequestId, SessionId, TurnId};
use daimon_core::model::{Audience, Delivery, DeliveryState, InputKind, Surface};

fn tell(s: &mut Sim, sid: &SessionId, turn: &TurnId, text: &str, key: &str) -> ControllerReply {
    let call = RequestId::new(format!("call-{key}-{}", s.t().0));
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call,
            turn: Some(turn.clone()),
            op: ControllerOp::TellHuman {
                text: text.into(),
                key: key.into(),
            },
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no controller reply: {other:?}"),
    }
}

fn told(reply: &ControllerReply) -> DeliveryId {
    match reply {
        ControllerReply::Ok { told: Some(d), .. } => d.clone(),
        other => panic!("not told: {other:?}"),
    }
}

fn refused(reason: ControllerRefusal) -> ControllerReply {
    ControllerReply::Refused { reason }
}

/// The notices a surface's writer has still to post.
fn pending(s: &Sim, surface: Surface) -> Vec<Delivery> {
    s.core
        .pending_deliveries(surface)
        .into_iter()
        .filter(|d| d.tell.is_some())
        .collect()
}

fn tells(s: &Sim) -> Vec<Delivery> {
    s.obs()
        .deliveries
        .into_iter()
        .filter(|d| d.tell.is_some())
        .collect()
}

/// A conversation whose human wrote on Telegram, and the turn of an
/// attention original that runs now.
fn attention_turn(s: &mut Sim, text: &str) -> (SessionId, TurnId) {
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "keep an eye on the incidents");
    s.serve(&sid, "will do");
    s.routine("c1", text);
    let (turn, _) = s.start(&sid);
    (sid, turn)
}

/// Told once: the same key again, in the same turn or a later one, names
/// the first notice and reserves nothing.
#[test]
fn an_attention_turn_tells_once_per_key() {
    let mut s = Sim::new();
    let (sid, turn) = attention_turn(&mut s, "x is critical");
    let first = told(&tell(
        &mut s,
        &sid,
        &turn,
        "x is critical now",
        "attention:x:e1:t2",
    ));
    assert_eq!(
        told(&tell(
            &mut s,
            &sid,
            &turn,
            "x is critical now",
            "attention:x:e1:t2"
        )),
        first
    );
    let waiting = pending(&s, Surface::Telegram);
    assert_eq!(waiting.len(), 1, "{waiting:?}");
    assert_eq!(waiting[0].id, first);
    assert_eq!(waiting[0].text, "x is critical now");
    assert_eq!(waiting[0].destination.surface, Surface::Telegram);
    assert_eq!(waiting[0].destination.conversation, "c1@Telegram");
    assert_eq!(
        waiting[0].destination.message, None,
        "a notice, not a reply"
    );
    assert_eq!(
        waiting[0].tell.as_ref().map(|t| (t.key.as_str(), &t.turn)),
        Some(("attention:x:e1:t2", &turn))
    );
    let t = s.t();
    s.core.delivery_sending(t, &first).unwrap();
    let t = s.t();
    s.core
        .delivery_published(t, &first, Some("901".into()))
        .unwrap();
    s.complete(&sid, &turn, "told them");
    // A later attention turn asks the same key: the same notice.
    s.routine("c1", "x is still critical");
    let (later, _) = s.start(&sid);
    assert_eq!(
        told(&tell(
            &mut s,
            &sid,
            &later,
            "x is critical",
            "attention:x:e1:t2"
        )),
        first
    );
    assert!(pending(&s, Surface::Telegram).is_empty());
    assert_eq!(tells(&s).len(), 1);
    // Another key is another notice.
    let other = told(&tell(
        &mut s,
        &sid,
        &later,
        "y went away",
        "attention:y:e1:t1",
    ));
    assert_ne!(other, first);
    assert!(s.core.indexes_consistent());
}

/// Reserved before it is sent: the call's commit writes the pending notice,
/// so a restart after `sending` leaves it uncertain, never posted again,
/// and asking the key again does not post it. A late receipt settles it
/// under its own id.
#[test]
fn reserved_before_sending_and_never_posted_twice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let d = {
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let (sid, turn) = attention_turn(&mut s, "x is critical");
        let d = told(&tell(&mut s, &sid, &turn, "x is critical", "k"));
        let t = s.t();
        s.core.delivery_sending(t, &d).unwrap();
        d
    };
    let mut s = Sim::reopen(&path, config(), caps(), 90_000);
    let state = |s: &Sim| {
        tells(s)
            .into_iter()
            .find(|x| x.id == d)
            .map(|x| x.state)
            .unwrap()
    };
    assert!(
        matches!(state(&s), DeliveryState::Uncertain { .. }),
        "{:?}",
        state(&s)
    );
    assert!(pending(&s, Surface::Telegram).is_empty());
    let sid = s.obs().conversations[0].session.clone().unwrap();
    s.boot(&sid);
    s.routine("c1", "x is still critical");
    let (turn, _) = s.start(&sid);
    assert_eq!(told(&tell(&mut s, &sid, &turn, "x is critical", "k")), d);
    assert!(
        pending(&s, Surface::Telegram).is_empty(),
        "an uncertain notice is never posted again"
    );
    // The surface's receipt comes late: recorded under the same id.
    let t = s.t();
    s.core.delivery_published(t, &d, Some("77".into())).unwrap();
    assert!(matches!(state(&s), DeliveryState::Published { .. }));
    assert_eq!(tells(&s).len(), 1);
}

/// A lost acknowledgement within the same process: uncertain, not resent.
#[test]
fn an_unacknowledged_notice_is_uncertain_not_resent() {
    let mut s = Sim::new();
    let (sid, turn) = attention_turn(&mut s, "x is critical");
    let d = told(&tell(&mut s, &sid, &turn, "x is critical", "k"));
    let t = s.t();
    s.core.delivery_sending(t, &d).unwrap();
    let t = s.t();
    s.core.delivery_unacknowledged(t, &d).unwrap();
    assert!(pending(&s, Surface::Telegram).is_empty());
    assert_eq!(told(&tell(&mut s, &sid, &turn, "x is critical", "k")), d);
    assert!(pending(&s, Surface::Telegram).is_empty());
}

/// Only a turn carrying attention originals, naming itself, may tell.
#[test]
fn refused_outside_attention_turns() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    // A turn of the human's own message.
    s.say("c1", "hello");
    let (turn, _) = s.start(&sid);
    assert_eq!(
        tell(&mut s, &sid, &turn, "hi", "k"),
        refused(ControllerRefusal::OutOfScope)
    );
    s.complete(&sid, &turn, "hi");
    // A turn of another module's original.
    s.module("c1", "an old heartbeat");
    let (turn, _) = s.start(&sid);
    assert_eq!(
        tell(&mut s, &sid, &turn, "hi", "k"),
        refused(ControllerRefusal::OutOfScope)
    );
    s.complete(&sid, &turn, "ok");
    // A call from outside any turn.
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s
        .core
        .controller(
            t,
            &token,
            ControllerOp::TellHuman {
                text: "hi".into(),
                key: "k".into(),
            },
        )
        .unwrap();
    assert_eq!(reply, refused(ControllerRefusal::OutOfScope));
    // An attention turn that ended: its capability is stale.
    s.routine("c1", "x is critical");
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "seen");
    assert_eq!(
        tell(&mut s, &sid, &turn, "hi", "k"),
        refused(ControllerRefusal::StaleCapability)
    );
    assert!(tells(&s).is_empty());
}

/// A stopped conversation tells nothing: the human's Stop comes first.
#[test]
fn a_stop_refuses_it() {
    let mut s = Sim::new();
    let (sid, turn) = attention_turn(&mut s, "x is critical");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(
        tell(&mut s, &sid, &turn, "x is critical", "k"),
        refused(ControllerRefusal::Paused)
    );
    assert!(tells(&s).is_empty());
}

/// Bounded: text and key in size, notices per turn and per hour. A spent
/// bound reserves nothing; a key already told is still answered.
#[test]
fn bounded_in_size_per_turn_and_per_hour() {
    let mut s = Sim::new();
    let (sid, turn) = attention_turn(&mut s, "many things");
    for (text, key) in [
        ("", "k"),
        ("   ", "k"),
        (&"x".repeat(MAX_TELL_TEXT + 1) as &str, "k"),
        ("bell\u{7}", "k"),
        ("ok", ""),
        ("ok", &"k".repeat(MAX_TELL_KEY + 1)),
        ("ok", "line\nbreak"),
    ] {
        assert_eq!(
            tell(&mut s, &sid, &turn, text, key),
            refused(ControllerRefusal::InvalidArguments),
            "{text:?} {key:?}"
        );
    }
    assert!(tells(&s).is_empty());
    told(&tell(
        &mut s,
        &sid,
        &turn,
        &format!("a\tb{}", "x".repeat(MAX_TELL_TEXT - 3)),
        "long but fine",
    ));
    for k in 1..PER_TURN {
        told(&tell(
            &mut s,
            &sid,
            &turn,
            "line one\nline two",
            &format!("t{k}"),
        ));
    }
    assert_eq!(
        tell(&mut s, &sid, &turn, "one more", "t-extra"),
        refused(ControllerRefusal::TooMany)
    );
    // Asked again, a told key is answered whatever the bound.
    told(&tell(&mut s, &sid, &turn, "again", "t1"));
    assert_eq!(tells(&s).len(), PER_TURN);
    s.complete(&sid, &turn, "done");
    // Across turns, the hour's bound.
    let mut n = PER_TURN;
    while n < PER_HOUR {
        s.routine("c1", &format!("change {n}"));
        let (turn, _) = s.start(&sid);
        told(&tell(&mut s, &sid, &turn, "news", &format!("h{n}")));
        n += 1;
        s.complete(&sid, &turn, "ok");
    }
    s.routine("c1", "one change too many");
    let (turn, _) = s.start(&sid);
    assert_eq!(
        tell(&mut s, &sid, &turn, "news", "h-extra"),
        refused(ControllerRefusal::TooMany)
    );
    s.complete(&sid, &turn, "ok");
    assert_eq!(tells(&s).len(), PER_HOUR);
    // An hour later there is room again.
    s.advance(3_600_001);
    s.routine("c1", "a change an hour later");
    let (turn, _) = s.start(&sid);
    told(&tell(&mut s, &sid, &turn, "news", "h-later"));
}

/// Scoped to the conversation's home: the surface the human last wrote
/// from (DaimonApp's when that was the app), else its own surface under its
/// own key; with neither it is unreachable.
#[test]
fn scoped_to_the_conversations_home() {
    // The human last wrote from the app: told in the app.
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "on telegram");
    s.serve(&sid, "ok");
    s.say_as(
        "c1",
        "from the app",
        Surface::Web,
        InputKind::Text,
        human(),
        Audience::Everyone,
    );
    s.serve(&sid, "ok");
    s.routine("c1", "x is critical");
    let (turn, _) = s.start(&sid);
    told(&tell(&mut s, &sid, &turn, "x is critical", "k"));
    let [d] = &tells(&s)[..] else {
        panic!("{:?}", tells(&s))
    };
    assert_eq!(d.destination.surface, Surface::Web);
    assert_eq!(d.destination.conversation, "c1@Web");
    assert_eq!(d.conversation, Some(c("c1")));
    assert_eq!(pending(&s, Surface::Web).len(), 1);
    assert!(pending(&s, Surface::Telegram).is_empty());

    // No human has written yet: its own configured surface, its own key.
    let mut s = Sim::new();
    let sid = s.conversation("100:7", "alpha");
    let t = s.t();
    s.core
        .set_home_surface(t, &c("100:7"), Surface::Telegram)
        .unwrap();
    s.routine("100:7", "x is critical");
    let (turn, _) = s.start(&sid);
    told(&tell(&mut s, &sid, &turn, "x is critical", "k"));
    let [d] = &tells(&s)[..] else {
        panic!("{:?}", tells(&s))
    };
    assert_eq!(d.destination.surface, Surface::Telegram);
    assert_eq!(d.destination.conversation, "100:7");

    // Neither (a conversation that lives inside the core): nothing reaches
    // a human.
    let mut s = Sim::new();
    let sid = s.conversation("c2", "alpha");
    let t = s.t();
    s.core
        .set_home_surface(t, &c("c2"), Surface::Internal)
        .unwrap();
    s.routine("c2", "x is critical");
    let (turn, _) = s.start(&sid);
    assert_eq!(
        tell(&mut s, &sid, &turn, "x is critical", "k"),
        refused(ControllerRefusal::Unreachable)
    );
    assert!(tells(&s).is_empty());
}

/// Mixed versions: an adapter of 1.13 is still served, and nothing it
/// reads changes. A reply to its calls carries no `told`, a reply of 1.13
/// still parses, and `tell_human`, `told` and `too_many` reach only an
/// adapter that called `tell_human`, which only 1.14 does.
#[test]
fn mixed_versions_see_no_change() {
    assert_eq!(
        CONTRACT_VERSION,
        ContractVersion {
            major: 1,
            minor: 14
        }
    );
    assert!(
        ContractVersion {
            major: 1,
            minor: 13
        }
        .compatible_with(CONTRACT_VERSION)
    );
    let ok = ControllerReply::Ok {
        goal: None,
        consultation: None,
        topic: None,
        told: None,
    };
    let json = serde_json::to_value(&ok).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"reply": "ok", "goal": null, "consultation": null}),
        "a reply to another call is the same as in 1.13"
    );
    let older: ControllerReply =
        serde_json::from_str(r#"{"reply":"ok","goal":null,"consultation":null}"#).unwrap();
    assert_eq!(older, ok);
    let op = serde_json::to_value(ControllerOp::TellHuman {
        text: "t".into(),
        key: "k".into(),
    })
    .unwrap();
    assert_eq!(op["op"], "tell_human", "{op}");
    let schema = serde_json::to_string(&daimon_core::contract::schema()).unwrap();
    for name in ["tell_human", "told", "too_many"] {
        assert!(schema.contains(name), "{name} is not in the schema");
    }
    // A delivery written by 1.13 (no `tell`) still loads as a plain notice,
    // and a plain notice is written as 1.13 wrote it.
    let plain = serde_json::json!({
        "id": "d1", "turn": null, "covers": [],
        "destination": {"surface": "telegram", "conversation": "1:2", "message": null},
        "audience": {"kind": "everyone"}, "part": 0, "parts": 1, "kind": "notice",
        "text": "t", "state": {"state": "pending"}, "created_at": 1
    });
    let d: Delivery = serde_json::from_value(plain.clone()).unwrap();
    assert!(d.tell.is_none());
    assert_eq!(serde_json::to_value(&d).unwrap(), plain);
}
