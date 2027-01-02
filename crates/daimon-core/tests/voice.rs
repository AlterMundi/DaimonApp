//! The voice that reads the daimon aloud is a state: a session is told it when
//! it opens, and one that is open reads once that it is another.

mod common;

use common::{Sim, caps, config};
use daimon_core::Store;
use daimon_core::contract::{AdapterEvent, BaseContext, IdentityCheck, Request, SpokenVoice};
use daimon_core::ids::{SessionId, Timestamp};
use daimon_core::model::{RefusalReason, TurnResult};

fn voice(called: &str, by: Option<&str>) -> SpokenVoice {
    SpokenVoice {
        called: Some(called.into()),
        by: by.map(str::to_owned),
        at: Timestamp(1_798_850_400_000),
    }
}

fn sim(first: Option<SpokenVoice>) -> Sim {
    let mut all = config();
    all.adapter.base_context = Some(BaseContext {
        voice: first,
        ..BaseContext::default()
    });
    Sim::with(all, Store::memory().unwrap(), caps())
}

/// What the model reads at the beginning of its next turn.
fn reads(s: &mut Sim, sid: &SessionId) -> String {
    s.hear("c1", "are you there?");
    let (turn, inputs) = s.start(sid);
    s.complete(sid, &turn, "I am here.");
    inputs[0].text.clone()
}

#[test]
fn another_voice_is_told_once_with_the_next_thing_that_is_read() {
    let mut s = sim(Some(voice("Cedar", None)));
    let sid = s.conversation("c1", "alpha");
    assert!(!reads(&mut s, &sid).contains("aloud"), "it opened with it");
    // two changes before anything is read: the last one, and no turn for it
    s.core.set_voice(Some(voice("Coral", Some("The tablet"))));
    s.core.set_voice(Some(voice("Bruja", Some("The\nphone"))));
    s.drain();
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Prepare { .. }))
            .is_none()
    );
    let text = reads(&mut s, &sid);
    assert!(text.starts_with("[core: the voice"), "{text}");
    let who = "It is now \"Bruja\", chosen by your person with \"The phone\" on 2027-01-02 ";
    assert!(text.contains(who) && !text.contains("Coral"), "{text}");
    assert!(!reads(&mut s, &sid).contains("aloud"));
    // the same one again, or not known: nothing is said
    for same in [
        Some(voice("Bruja", None)),
        None,
        Some(voice("Bruja", Some("The tablet"))),
    ] {
        s.core.set_voice(same);
        assert!(!reads(&mut s, &sid).contains("aloud"));
    }
    // by hand
    s.core.set_voice(Some(voice("Cedar", None)));
    let text = reads(&mut s, &sid);
    assert!(
        text.contains("\"Cedar\"; who set it is not recorded"),
        "{text}"
    );
}

/// A turn that the harness refused before its model read it told nothing.
#[test]
fn a_voice_that_was_not_read_is_told_again() {
    let mut s = sim(None);
    let sid = s.conversation("c1", "alpha");
    s.core.set_voice(Some(voice("Coral", None)));
    s.hear("c1", "are you there?");
    let (turn, inputs) = s.take_prepare(&sid).unwrap();
    assert!(inputs[0].text.contains("\"Coral\""));
    let refused = TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Busy,
        reset: None,
    };
    s.outcome(&sid, &turn, refused);
    s.advance(60_000);
    let (_, inputs) = s.start(&sid);
    assert!(inputs[0].text.contains("\"Coral\""), "{inputs:?}");
}

/// A worker that opens again is told it there.
#[test]
fn what_opens_is_told_the_voice_of_now() {
    let mut s = sim(Some(voice("Cedar", None)));
    let sid = s.conversation("c1", "alpha");
    reads(&mut s, &sid);
    s.core.set_voice(Some(voice("Coral", None)));
    s.exit(&sid);
    s.describe(&sid);
    let given = s.take_request(&sid, |r| matches!(r, Request::Open { .. }));
    let Some(Request::Open { config, .. }) = given else {
        panic!("{given:?}");
    };
    assert_eq!(
        config.base_context.unwrap().voice,
        Some(voice("Coral", None))
    );
    let opened = AdapterEvent::Opened {
        native_session: format!("native-{sid}"),
        identity: IdentityCheck::Attestation {
            identity: "b@e".into(),
        },
        recovered: Vec::new(),
    };
    s.event(&sid, opened);
    assert!(!reads(&mut s, &sid).contains("aloud"));
}
