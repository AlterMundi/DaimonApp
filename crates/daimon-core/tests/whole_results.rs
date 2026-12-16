//! #1637: a result is retained and delivered whole. A consulted answer far
//! over the old engine's 4,000-character page keeps every character in the
//! store, in the return, across a restart and a move to another core, and in
//! the turn that reads it; a surface without a length limit gets the final
//! answer in one piece.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, ControllerOp, Request};
use daimon_core::ids::RequestId;
use daimon_core::model::{
    Audience, ConsultScope, ConsultationState, DeliveryKind, InputKind, Surface, Visibility,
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
                scope: ConsultScope::Conversation,
                visibility: Visibility::Private,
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
