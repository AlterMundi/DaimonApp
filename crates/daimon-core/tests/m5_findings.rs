//! Findings of the M5 live test move (docs/core-m5-test-move.md).

mod common;

use common::{Sim, c};
use daimon_core::contract::Request;
use daimon_core::model::Surface;

/// Finding 2: an internal instruction and a person's message never share a
/// turn, and the instruction's `<daimon-result>` declaration never reaches
/// a person: the internal return keeps it, every human-facing text is
/// stripped.
#[test]
fn an_internal_turn_takes_no_human_steer_and_no_declaration_reaches_a_person() {
    let mut a = Sim::new();
    let sid = a.conversation("t", "alpha");
    let instruction = a.module("t", "#t run the synthetic check");
    let (turn, inputs) = a.start(&sid);
    assert!(inputs.iter().any(|i| i.original == instruction));
    // A person writes while the internal turn runs: not steered into it.
    let person = a.say("t", "remember the word lapacho");
    assert!(
        a.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "a person's original was steered into an internal turn"
    );
    a.complete(
        &sid,
        &turn,
        "Not done.\n\n<daimon-result>{\"requests\":[\"r\"],\"covered\":[\"i\"],\"completed\":[],\"deferred\":[\"i\"]}</daimon-result>",
    );
    // Its own turn, with only the person's original.
    let (turn2, inputs2) = a.start(&sid);
    assert_eq!(
        inputs2.iter().map(|i| &i.original).collect::<Vec<_>>(),
        vec![&person]
    );
    a.complete(
        &sid,
        &turn2,
        "Got it.\n<daimon-result>{\"requests\":[\"x\"],\"covered\":[],\"completed\":[],\"deferred\":[]}</daimon-result>",
    );
    let obs = a.obs();
    let to_person: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(&person))
        .collect();
    assert!(!to_person.is_empty());
    for d in &to_person {
        assert_ne!(d.destination.surface, Surface::Internal);
        assert!(!d.text.contains("daimon-result"), "{}", d.text);
        assert!(
            !d.text.contains("Not done"),
            "the internal answer reached a person"
        );
    }
    assert_eq!(to_person[0].text, "Got it.");
    // The internal return keeps its declaration (evidence for the requester).
    let internal: Vec<_> = obs
        .deliveries
        .iter()
        .filter(|d| d.covers.contains(&instruction))
        .collect();
    assert!(
        internal
            .iter()
            .all(|d| d.destination.surface == Surface::Internal)
    );
    assert!(internal.iter().any(|d| d.text.contains("<daimon-result>")));
    let _ = c("t");
}

/// The declaration is parsed and removed; one that does not parse is still
/// removed (never shown to a person).
#[test]
fn a_declaration_is_split_from_the_answer() {
    use daimon_core::declaration::{split, strip};
    let text = "Done.\n\n<daimon-result>{\"requests\":[\"r\"],\"covered\":[\"i\"],\"completed\":[],\"deferred\":[\"i\"]}</daimon-result>\n";
    let (body, d) = split(text);
    assert_eq!(body, "Done.");
    let d = d.expect("a parsed declaration");
    assert_eq!(d.deferred, vec!["i".to_string()]);
    assert!(d.completed.is_empty());
    assert_eq!(strip("plain answer"), "plain answer");
    assert_eq!(strip("x\n<daimon-result>not json</daimon-result>"), "x");
}

/// A core time in the RFC 3339 form other engines write (M5 finding 4).
#[test]
fn a_timestamp_renders_as_rfc3339() {
    use daimon_core::ids::Timestamp;
    assert_eq!(
        Timestamp(0).rfc3339(),
        "1970-01-01T00:00:00.000000000+00:00"
    );
    assert_eq!(
        Timestamp(1_797_085_806_123).rfc3339(),
        "2026-12-12T14:30:06.123000000+00:00"
    );
}
