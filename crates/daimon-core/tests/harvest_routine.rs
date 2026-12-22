//! The owner's sleep harvest (DMK session harvest): a routine module
//! original at the core ingress, attributed to `harvest`, with an internal
//! return address. Its answer is for the harvest alone: the core publishes
//! it to no person's surface, a person's message is never folded into its
//! turn, and that person's own answer goes where they wrote.

mod common;

use common::Sim;
use daimon_core::contract::Request;
use daimon_core::ids::OriginalId;
use daimon_core::model::{Audience, Author, DeliveryState, InputKind, Surface, WakeClass};

fn harvest(s: &mut Sim) -> OriginalId {
    s.say_woken(
        "c1",
        "harvest: what did you learn in turns 10-20?",
        Surface::Internal,
        InputKind::Text,
        Author::Module {
            name: "harvest".into(),
        },
        Audience::Everyone,
        WakeClass::Routine,
    )
}

#[test]
fn a_harvest_answer_reaches_no_person_and_takes_no_persons_message() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let asked = harvest(&mut s);
    let (turn, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert!(inputs[0].text.contains("what did you learn"));
    // The person writes while the harvest turn runs: never steered into it.
    let person = s.say("c1", "hola");
    assert!(
        !s.sent
            .iter()
            .any(|(to, r)| to == &sid && matches!(r, Request::Steer { .. })),
        "a person's message is never folded into the harvest's turn"
    );
    s.complete(
        &sid,
        &turn,
        "I learned that the build guard floor is 55 GB.",
    );
    let obs = s.obs();
    let harvest_turn = obs.turns.iter().find(|t| t.id == turn).unwrap();
    assert_eq!(harvest_turn.originals, vec![asked.clone()]);
    let answer: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.turn.as_ref() == Some(&turn) || d.covers.contains(&asked))
        .collect();
    assert!(!answer.is_empty(), "the answer is in the core's record");
    for d in &answer {
        assert_eq!(d.destination.surface, Surface::Internal, "{d:?}");
        assert!(
            matches!(d.state, DeliveryState::Published { message: None, .. }),
            "never handed to a surface: {d:?}"
        );
    }
    assert!(
        obs.deliveries
            .iter()
            .filter(|d| d.destination.surface != Surface::Internal)
            .all(|d| !d.covers.contains(&asked) && d.turn.as_ref() != Some(&turn)),
        "nothing about the harvest is addressed to a person"
    );
    // The person's message is answered in its own turn, where they wrote.
    let next = s.serve(&sid, "hola, Nicolás");
    let obs = s.obs();
    let theirs = obs.turns.iter().find(|t| t.id == next).unwrap();
    assert_eq!(theirs.originals, vec![person.clone()]);
    assert!(
        obs.deliveries
            .iter()
            .any(|d| d.covers.contains(&person) && d.destination.surface == Surface::Telegram)
    );
}
