//! #1680: the turn deadline measures silence, a turn it stops tells its
//! human, and what a native session writes outside any turn is published once.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ControllerOp, Request, SteerAck,
};
use daimon_core::engine::{Incoming, NewConversation};
use daimon_core::ids::{Clock, HumanId, OriginalId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    Audience, Author, ConsultScope, Delivery, DeliveryKind, InputKind, InterruptCause, ResultPart,
    ReturnAddress, Spend, Surface, TurnResult, Visibility,
};
use daimon_core::{CoreConfig, Store};

fn interrupted(text: &str) -> TurnResult {
    TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: vec![ResultPart {
            text: text.into(),
            audience: None,
        }],
    }
}

fn work(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    s.event(
        sid,
        AdapterEvent::Work {
            turn: turn.clone(),
            spend: Spend::default(),
            tools: None,
        },
    );
}

fn asked_to_stop(s: &mut Sim, sid: &SessionId) -> bool {
    s.take_request(sid, |r| matches!(r, Request::Interrupt { .. }))
        .is_some()
}

fn late(s: &mut Sim, sid: &SessionId, id: &str, turn: Option<&TurnId>, text: &str) {
    s.event(
        sid,
        AdapterEvent::LateText {
            id: id.into(),
            turn: turn.cloned(),
            text: text.into(),
        },
    );
}

/// What the human can be shown now.
fn shown(s: &Sim) -> Vec<Delivery> {
    s.core.pending_deliveries(Surface::Telegram)
}

fn texts(s: &Sim) -> Vec<String> {
    shown(s).into_iter().map(|d| d.text).collect()
}

/// Every late text with a destination, on any surface.
fn published_late(s: &Sim) -> Vec<Delivery> {
    let mut all = s.obs().deliveries;
    all.retain(|d| d.late.is_some() && d.kind == DeliveryKind::Answer);
    all
}

/// The harness takes the message steered into its turn.
fn steered(s: &mut Sim, sid: &SessionId) {
    let Some(Request::Steer { input, .. }) =
        s.take_request(sid, |r| matches!(r, Request::Steer { .. }))
    else {
        panic!("no steer");
    };
    s.event(
        sid,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
}

fn notices(s: &Sim) -> Vec<Delivery> {
    let mut all = s.obs().deliveries;
    all.retain(|d| d.kind == DeliveryKind::Notice);
    all
}

fn publish(s: &mut Sim) {
    for d in shown(s) {
        let t = s.t();
        s.core.delivery_sending(t, &d.id).unwrap();
        s.core.delivery_published(t, &d.id, None).unwrap();
    }
}

fn say_private(s: &mut Sim, text: &str) -> OriginalId {
    s.say_as(
        "c1",
        text,
        Surface::Telegram,
        InputKind::Text,
        human(),
        Audience::Human {
            id: HumanId::new("100"),
        },
    )
}

#[test]
fn inputs_for_the_same_readers_name_one_place() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let mut place = |private: bool| {
        if private {
            say_private(&mut s, "a question");
        } else {
            s.say("c1", "a question");
        }
        let (turn, inputs) = s.start(&sid);
        s.complete(&sid, &turn, "an answer");
        inputs[0].place.clone().expect("a place")
    };
    let (open, private) = (place(false), place(true));
    assert_ne!(open, private);
    assert_eq!((open, private), (place(false), place(true)));
}

#[test]
fn an_input_names_the_surface_where_a_person_wrote_it() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    for surface in [Surface::Telegram, Surface::Web] {
        s.say_as(
            "c1",
            "a question",
            surface,
            InputKind::Text,
            human(),
            Audience::Everyone,
        );
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs[0].surface, Some(surface));
        assert_eq!(inputs[0].client, None, "nothing said, nothing told");
        s.complete(&sid, &turn, "an answer");
    }
    s.session_request("c1", "a request");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].surface, None);
}

#[test]
fn a_turn_that_shows_work_outlives_the_deadline() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "build it");
    let (turn, _) = s.start(&sid);
    for i in 0..20 {
        s.advance(9_000);
        if i % 2 == 0 {
            work(&mut s, &sid, &turn);
        } else {
            s.event(
                &sid,
                AdapterEvent::Progress {
                    turn: turn.clone(),
                    text: format!("step {i}"),
                },
            );
        }
        assert!(!asked_to_stop(&mut s, &sid), "cut at step {i}");
    }
    s.complete(&sid, &turn, "built");
    assert_eq!(s.outcome_of(&o), "settled");
    assert_eq!(texts(&s), ["built"]);
}

#[test]
fn the_limit_of_a_whole_turn_still_stops_it() {
    let limited = CoreConfig {
        turn_max_ms: 30_000,
        ..config()
    };
    let mut s = Sim::with(limited, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "loop");
    let (turn, _) = s.start(&sid);
    let mut steps = 0;
    while !asked_to_stop(&mut s, &sid) {
        steps += 1;
        assert!(steps < 10, "never stopped");
        s.advance(5_000);
        work(&mut s, &sid, &turn);
    }
    assert!((5..=6).contains(&steps), "{steps}");
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    assert_eq!(
        texts(&s),
        [
            "[No answer: the turn reached the limit of 30 seconds, so it was stopped. Ask the same conversation to continue.]"
        ]
    );
}

#[test]
fn a_silent_turn_is_stopped_with_its_text_and_one_notice() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "hang");
    let (turn, _) = s.start(&sid);
    s.advance(9_000);
    assert!(!asked_to_stop(&mut s, &sid));
    s.advance(2_000);
    assert!(asked_to_stop(&mut s, &sid));
    // An interrupt already asked stands, whatever arrives now.
    work(&mut s, &sid, &turn);
    s.outcome(&sid, &turn, interrupted("half of it"));
    for _ in 0..5 {
        s.advance(60_000);
    }
    let seen = shown(&s);
    assert_eq!(
        seen.iter().map(|d| d.text.as_str()).collect::<Vec<_>>(),
        [
            "half of it",
            "[This answer is incomplete: the turn showed no sign of work for 10 seconds, so it was stopped. Ask the same conversation to continue.]"
        ]
    );
    let own = s.original(&o);
    assert_eq!(own.outcome, "interrupted");
    for d in &seen {
        assert_eq!(d.covers, std::slice::from_ref(&o));
        assert_eq!(d.destination.message.as_deref(), Some("m1"));
    }
    assert_eq!(notices(&s).len(), 1);
    assert!(s.ended.is_empty(), "the worker confirmed the stop");
    // The request can be resumed at once.
    let again = s.say("c1", "continue");
    s.serve(&sid, "the rest");
    assert_eq!(s.outcome_of(&again), "settled");
}

#[test]
fn a_hung_worker_is_ended_with_one_notice() {
    // A draft is shown only where the adapter names no audience per part.
    let plain = Capabilities {
        part_audiences: false,
        ..caps()
    };
    let mut s = Sim::with(config(), Store::memory().unwrap(), plain);
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "hang");
    let (turn, _) = s.start(&sid);
    s.event(
        &sid,
        AdapterEvent::Progress {
            turn,
            text: "I was saying".into(),
        },
    );
    s.advance(11_000);
    assert!(asked_to_stop(&mut s, &sid));
    s.advance(2_000);
    assert_eq!(s.ended, std::slice::from_ref(&sid));
    s.exit(&sid);
    s.boot(&sid);
    s.advance(60_000);
    assert_eq!(s.outcome_of(&o), "uncertain");
    let seen = shown(&s);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0].text, "I was saying");
    assert_eq!(seen[0].kind, DeliveryKind::Progress);
    assert!(
        seen[1].text.contains("no sign of work for 10 seconds")
            && seen[1].text.contains("the conversation goes on"),
        "{}",
        seen[1].text
    );
    assert_eq!(notices(&s).len(), 1);
    // Nobody has to settle it: the next message is served.
    let next = s.say("c1", "are you there?");
    s.serve(&sid, "I am");
    assert_eq!(s.outcome_of(&next), "settled");
}

#[test]
fn a_private_originals_notice_stays_private() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let o = say_private(&mut s, "between us");
    let (turn, _) = s.start(&sid);
    s.advance(11_000);
    assert!(asked_to_stop(&mut s, &sid));
    s.outcome(&sid, &turn, interrupted("a secret"));
    // A later public message moves the conversation's home, not the notice.
    s.say("c1", "public");
    let about: Vec<Delivery> = shown(&s)
        .into_iter()
        .filter(|d| d.covers.contains(&o))
        .collect();
    assert_eq!(about.len(), 2);
    for d in shown(&s) {
        assert_ne!(d.audience, Audience::Everyone, "{d:?}");
        assert_eq!(d.destination.message.as_deref(), Some("m1"));
    }
    // So does what its work writes later.
    let public = s.start(&sid).0;
    s.complete(&sid, &public, "to all");
    late(&mut s, &sid, "l1", Some(&turn), "its secret report");
    late(&mut s, &sid, "l2", Some(&public), "public report");
    let written = published_late(&s);
    assert_eq!(written.len(), 2);
    for d in written {
        let private = d.late.as_deref() == Some("l1");
        assert_eq!(d.audience != Audience::Everyone, private, "{d:?}");
    }
}

#[test]
fn every_original_of_a_stopped_turn_gets_its_own_notice() {
    for text in ["", "half of it"] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        let m1 = s.say("c1", "work");
        let (turn, _) = s.start(&sid);
        let m2 = s.say("c1", "and this");
        steered(&mut s, &sid);
        s.advance(11_000);
        assert!(asked_to_stop(&mut s, &sid));
        s.outcome(&sid, &turn, interrupted(text));
        let told: Vec<_> = notices(&s)
            .into_iter()
            .map(|d| (d.destination.message.unwrap(), d.covers))
            .collect();
        assert_eq!(
            told,
            [
                ("m1".to_string(), vec![m1.clone()]),
                ("m2".to_string(), vec![m2.clone()])
            ],
            "{text:?}"
        );
        for d in notices(&s) {
            assert_eq!(d.text.contains("incomplete"), !text.is_empty(), "{d:?}");
        }
        // The answer they share is delivered once.
        let mut answers = shown(&s);
        answers.retain(|d| d.kind != DeliveryKind::Notice);
        assert_eq!(answers.len(), usize::from(!text.is_empty()), "{answers:?}");
        for d in answers {
            assert_eq!(d.covers, [m1.clone(), m2.clone()]);
        }
    }
}

#[test]
fn late_text_of_an_unknown_request_is_kept_and_shown_to_nobody() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    say_private(&mut s, "a long job");
    let job = s.serve(&sid, "started");
    let other = HumanId::new("200");
    s.say_as(
        "c1",
        "an unrelated question",
        Surface::Web,
        InputKind::Text,
        Author::Human { id: other.clone() },
        Audience::Human { id: other },
    );
    s.serve(&sid, "answered");
    late(&mut s, &sid, "l1", None, "the job's report");
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.boot(&sid);
    late(&mut s, &sid, "l1", None, "the job's report");
    assert_eq!(published_late(&s), []);
    let kept = s.obs().conversations[0].kept_texts.clone();
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (kept[0].id.as_str(), kept[0].text.as_str()),
        ("l1", "the job's report")
    );
    // Even that it exists would tell one human of the other's private work.
    assert_eq!(notices(&s), []);
    // The same text, once its request is known.
    late(&mut s, &sid, "l1", Some(&job), "the job's report");
    late(&mut s, &sid, "l1", Some(&job), "the job's report");
    late(&mut s, &sid, "l1", None, "the job's report");
    let written = published_late(&s);
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].destination.surface, Surface::Telegram);
    assert_eq!(
        written[0].audience,
        Audience::Human {
            id: HumanId::new("100")
        }
    );
    assert_eq!(s.obs().conversations[0].kept_texts, []);
}

#[test]
fn the_human_is_told_once_that_texts_are_kept() {
    for private in [false, true] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        if private {
            say_private(&mut s, "a job");
        } else {
            s.say("c1", "a job");
        }
        s.serve(&sid, "started");
        publish(&mut s);
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        publish(&mut s);
        for id in ["l1", "l2", "l1"] {
            late(&mut s, &sid, id, None, "secret words");
        }
        assert_eq!(shown(&s), [], "told while stopped");
        let t = s.t();
        s.core.resume(t, &c("c1")).unwrap();
        let told: Vec<Delivery> = shown(&s)
            .into_iter()
            .filter(|d| d.text.contains("kept_texts"))
            .collect();
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(!told[0].text.contains("secret words"));
        assert_eq!(told[0].kind, DeliveryKind::Notice);
        assert_eq!(told[0].destination.message, None);
        assert_eq!(told[0].audience != Audience::Everyone, private);
        publish(&mut s);
        late(&mut s, &sid, "l3", None, "more");
        assert_eq!(shown(&s), []);
        assert_eq!(s.obs().conversations[0].kept_texts.len(), 3);
    }
}

#[test]
fn late_text_of_a_goal_continuation_goes_where_it_answers() {
    for (answer, moved) in [(true, true), (false, false), (false, true)] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "start");
        s.serve(&sid, "started");
        let t = s.t();
        s.core
            .set_goal(t, &c("c1"), "finish it".into(), human())
            .unwrap();
        let goal_revision = s.obs().goals[0].revision;
        s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request: RequestId::new("r"),
                goal_revision,
            },
        );
        let Some(Request::Continuation {
            decision: ContinuationDecision::Continue { turn, .. },
            ..
        }) = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
        else {
            panic!("not continued");
        };
        if answer {
            s.complete(&sid, &turn, "left it running");
        } else {
            s.outcome(&sid, &turn, TurnResult::completed(Vec::new()));
        }
        if moved {
            s.say_as(
                "c1",
                "from elsewhere",
                Surface::Web,
                InputKind::Text,
                human(),
                Audience::Everyone,
            );
        }
        late(&mut s, &sid, "l1", Some(&turn), "the report");
        let written = published_late(&s);
        // It wrote nothing, and its humans write from two places: kept.
        assert_eq!(written.len(), usize::from(answer || !moved));
        for d in written {
            assert_eq!(d.destination.surface, Surface::Telegram);
            assert_eq!(d.destination.message, None);
            assert_eq!(d.audience, Audience::Everyone);
            if answer {
                let all = s.obs().deliveries;
                let own = all.iter().find(|d| d.text == "left it running").unwrap();
                assert_eq!(
                    (&own.destination, &own.audience),
                    (&d.destination, &d.audience)
                );
            }
        }
    }
}

/// Review of #2158: whom a goal's step speaks to is fixed as it begins, and
/// its answer and its late text both keep it, whoever writes meanwhile. The
/// paired person has another identifier on each client, and somebody else has
/// theirs of one on the other.
#[test]
fn a_goal_continuation_speaks_to_whom_it_began_for() {
    use daimon_core::contract::{BaseContext, ClientIdentifier, PairedHuman};
    use daimon_core::model::SpeaksTo;
    let person = |id: &str| Author::Human {
        id: daimon_core::ids::HumanId::new(id),
    };
    let app = person("person@example.org");
    for (first, then, speaks_to) in [
        (
            (Surface::Web, &app),
            (Surface::Telegram, "200"),
            SpeaksTo::Paired,
        ),
        (
            (Surface::Web, &app),
            (Surface::Web, "100"),
            SpeaksTo::Paired,
        ),
        (
            (Surface::Web, &person("200")),
            (Surface::Telegram, "100"),
            SpeaksTo::Another,
        ),
        (
            (Surface::Web, &person("100")),
            (Surface::Web, "person@example.org"),
            SpeaksTo::Another,
        ),
    ] {
        let mut config = common::config();
        let ids = [("telegram", "100"), ("web", "person@example.org")];
        config.adapter.base_context = Some(BaseContext {
            human: Some(Box::new(PairedHuman {
                name: Some("Person".into()),
                identifiers: ids
                    .map(|(client, id)| ClientIdentifier {
                        client: client.into(),
                        id: id.into(),
                    })
                    .to_vec(),
            })),
            ..BaseContext::default()
        });
        let mut s = Sim::with(
            config,
            daimon_core::Store::memory().unwrap(),
            common::caps(),
        );
        let sid = s.conversation("c1", "alpha");
        let say = |s: &mut Sim, text: &str, surface: Surface, by: &Author| {
            s.say_as(
                "c1",
                text,
                surface,
                InputKind::Text,
                by.clone(),
                Audience::Everyone,
            )
        };
        say(&mut s, "start", first.0, first.1);
        s.serve(&sid, "started");
        // One that no person asked for changes nothing.
        let module = Author::Module {
            name: "alerts".into(),
        };
        say(&mut s, "an alert", Surface::Internal, &module);
        s.serve(&sid, "seen");
        let t = s.t();
        s.core
            .set_goal(t, &c("c1"), "finish it".into(), first.1.clone())
            .unwrap();
        let goal_revision = s.obs().goals[0].revision;
        let request = RequestId::new("r");
        s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request,
                goal_revision,
            },
        );
        let Some(Request::Continuation {
            decision: ContinuationDecision::Continue { turn, .. },
            ..
        }) = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
        else {
            panic!("not continued");
        };
        s.complete(&sid, &turn, "left it running");
        // Somebody else's message, before its late text.
        say(&mut s, "meanwhile", then.0, &person(then.1));
        late(&mut s, &sid, "l1", Some(&turn), "the report");
        let of = |text: &str| {
            let d = s.core.deliveries().find(|d| d.text == text).unwrap();
            (d.destination.surface, d.speaks_to)
        };
        for text in ["started", "left it running", "the report"] {
            assert_eq!(of(text), (first.0, Some(speaks_to)), "{text}");
        }
    }
}

#[test]
fn two_private_destinations_never_share_a_turn() {
    // Two private destinations of one person never share a turn any more
    // (SabioAstra r3 #1797-3): the second waits for its own, so a late text
    // of the first turn has one destination and none is ambiguous.
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let first = say_private(&mut s, "a long job");
    let (turn, _) = s.start(&sid);
    let second = s.say_as(
        "c1",
        "mine too",
        Surface::Web,
        InputKind::Text,
        human(),
        Audience::Human {
            id: HumanId::new("100"),
        },
    );
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "a second destination was steered into the turn"
    );
    s.complete(&sid, &turn, "started");
    let (next, inputs) = s.start(&sid);
    assert_eq!(inputs[0].original, second);
    s.complete(&sid, &next, "yours");
    assert_eq!(s.original(&first).answers, 1);
    assert_eq!(s.original(&second).answers, 1);
}

#[test]
fn a_human_stop_gets_no_deadline_notice() {
    for past_deadline in [false, true] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        let o = s.say("c1", "work");
        let (turn, _) = s.start(&sid);
        if past_deadline {
            s.advance(11_000);
        }
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.outcome(&sid, &turn, interrupted("half of it"));
        s.advance(60_000);
        assert_eq!(s.outcome_of(&o), "interrupted");
        for text in texts(&s) {
            assert!(text.starts_with("Stop"), "{text}");
        }
    }
}

#[test]
fn late_text_reaches_the_human_once_also_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let o = s.say("c1", "long work");
    let (turn, _) = s.start(&sid);
    s.advance(11_000);
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    let live = s.obs().turns.len();
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.boot(&sid);
    // The adapter sends again what the core may have missed.
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    late(
        &mut s,
        &sid,
        "l2",
        Some(&turn),
        "written while the core was away",
    );
    let written = published_late(&s);
    assert_eq!(
        written.iter().map(|d| d.text.as_str()).collect::<Vec<_>>(),
        ["the report", "written while the core was away"]
    );
    for d in &written {
        assert_eq!(d.kind, DeliveryKind::Answer);
        assert_eq!(d.destination.message.as_deref(), Some("m1"));
    }
    // It is no answer of the turn, and starts none.
    assert_eq!(s.original(&o).answers, 0);
    assert_eq!(s.obs().turns.len(), live);
}

#[test]
fn late_text_waits_while_the_conversation_is_stopped() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "work");
    let (turn, _) = s.start(&sid);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    s.advance(60_000);
    assert!(!texts(&s).contains(&"the report".to_string()));
    // Nor is it done for whoever shows it elsewhere, before or after.
    let given = |s: &Sim| {
        let d = (s.core.deliveries()).find(|d| d.text == "the report");
        s.core.given(d.unwrap())
    };
    assert!(!given(&s));
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    assert!(texts(&s).contains(&"the report".to_string()));
    assert!(!given(&s), "released, and not handed over");
    publish(&mut s);
    assert!(given(&s));
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    assert!(!given(&s));
}

#[test]
fn a_handover_does_not_let_a_stopped_late_text_out() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "work");
    let turn = s.serve(&sid, "started");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    let t = s.t();
    s.core.hold_for_handover(t, &c("c1"), "out").unwrap();
    assert!(!texts(&s).contains(&"the report".to_string()));
    publish(&mut s);
    // It would be lost on the other engine: the handover waits for it.
    assert!(s.core.rest(&c("c1")).unwrap().delivering);
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    assert_eq!(texts(&s).last().unwrap(), "the report");
    publish(&mut s);
    assert!(!s.core.rest(&c("c1")).unwrap().delivering);
}

#[test]
fn a_stop_holds_a_late_text_the_surface_already_read() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "work");
    let turn = s.serve(&sid, "started");
    publish(&mut s);
    late(&mut s, &sid, "l1", Some(&turn), "the report");
    let read = shown(&s).pop().unwrap();
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    assert!(s.core.delivery_sending(t, &read.id).is_err());
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    assert!(shown(&s).iter().any(|d| d.id == read.id));
    s.core.delivery_sending(t, &read.id).unwrap();
}

#[test]
fn a_session_that_keeps_waking_itself_is_paused() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "watch it");
    let turn = s.serve(&sid, "watching");
    let limit = config().automatic_limit as usize;
    for i in 0..limit + 10 {
        late(&mut s, &sid, &format!("l{i}"), Some(&turn), "again");
        publish(&mut s);
    }
    let published = |s: &Sim| {
        let all = s.obs().deliveries;
        all.iter()
            .filter(|d| d.late.is_some() && d.state != daimon_core::model::DeliveryState::Pending)
            .count()
    };
    assert_eq!(published(&s), limit);
    assert_eq!(notices(&s).len(), 1);
    assert!(notices(&s)[0].text.starts_with("Paused: "));
    // Nothing is lost: the next message lets the rest through.
    s.say("c1", "go on");
    assert_eq!(shown(&s).len(), 10);
}

#[test]
fn a_consulting_conversation_is_told_of_the_deadline() {
    let mut s = Sim::new();
    let alpha = s.conversation("c1", "alpha");
    let beta = s.conversation("c2", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "ask beta");
    let (turn, _) = s.start(&alpha);
    s.event(
        &alpha,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op: ControllerOp::Consult {
                to: c("c2"),
                question: "what does beta know?".into(),
                scope: ConsultScope::Conversation,
                visibility: Visibility::Private,
                project: None,
            },
        },
    );
    s.complete(&alpha, &turn, "consulting");
    let (asked, _) = s.start(&beta);
    s.advance(11_000);
    assert!(asked_to_stop(&mut s, &beta));
    s.outcome(&beta, &asked, interrupted("half of it"));
    let (_, inputs) = s.start(&alpha);
    assert!(
        inputs[0].text.contains("half of it") && inputs[0].text.contains("no sign of work"),
        "{}",
        inputs[0].text
    );
}

#[test]
fn a_session_request_is_told_of_the_deadline() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let o = s.session_request("c1", "check it");
    let (turn, _) = s.start(&sid);
    s.advance(11_000);
    s.outcome(
        &sid,
        &turn,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    let answers = s.obs().logical_answers(&o);
    assert_eq!(answers.len(), 1);
    assert!(answers[0].rendered("").contains("no sign of work"));
}

/// A worker that speaks the contract: it accepts a turn and goes on in
/// silence, and confirms an interrupt unless it is deaf to it.
struct Quiet {
    deaf: bool,
}

impl daimon_core::host::Launcher for Quiet {
    fn command(
        &self,
        _: &SessionId,
        _: &daimon_core::ids::HarnessName,
    ) -> Option<std::process::Command> {
        let event = |e: AdapterEvent| serde_json::to_string(&e).unwrap();
        let descriptor = event(AdapterEvent::Descriptor {
            descriptor: daimon_core::contract::Descriptor {
                contract: daimon_core::contract::CONTRACT_VERSION,
                harness: "alpha".into(),
                version: "v1".into(),
                profile: "quiet".into(),
                capabilities: caps(),
            },
        });
        let turn = TurnId::new("TURN");
        let prepared = event(AdapterEvent::Prepared { turn: turn.clone() });
        let stopped = event(AdapterEvent::Outcome {
            turn,
            result: interrupted(""),
            ran_tool: None,
            stopped_early: None,
        });
        let script = r#"
say() { printf '%s\n' "$1" | sed "s/TURN/$turn/"; }
say "$DESCRIPTOR"
while read -r line; do
  turn=$(printf '%s' "$line" | sed -n 's/.*"turn":"\([^"]*\)".*/\1/p')
  identity=$(printf '%s' "$line" | sed -n 's/.*"identity":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"op":"open"'*) say '{"event":"opened","native_session":"n1","identity":{"kind":"attestation","identity":"'"$identity"'"},"recovered":[]}' ;;
    *'"op":"prepare"'*) say "$PREPARED" ;;
    *'"op":"interrupt"'*) [ -z "$STOPPED" ] || say "$STOPPED" ;;
  esac
done"#;
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", script])
            .env("DESCRIPTOR", descriptor)
            .env("PREPARED", prepared)
            .env("STOPPED", if self.deaf { "" } else { &stopped });
        Some(cmd)
    }
}

/// A host clock the test moves.
#[derive(Clone)]
struct TestClock(std::sync::Arc<std::sync::atomic::AtomicU64>);

impl daimon_core::ids::Clock for TestClock {
    fn now(&self) -> daimon_core::ids::Timestamp {
        daimon_core::ids::Timestamp(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }
}

impl TestClock {
    fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A host whose worker was just given a turn.
fn host_at_work(config: CoreConfig) -> (daimon_core::host::Host, TestClock) {
    host_after(0, Quiet { deaf: false }, config)
}

/// The same, on a host held that often before, ten seconds apart: for 1.2 s,
/// and for a minute the last time.
fn host_after(
    pauses: u32,
    worker: Quiet,
    config: CoreConfig,
) -> (daimon_core::host::Host, TestClock) {
    let clock = TestClock(std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
        1_000,
    )));
    let core = daimon_core::Core::open(Store::memory().unwrap(), config, clock.now()).unwrap();
    let mut host = daimon_core::host::Host::new(core, Box::new(worker), Box::new(clock.clone()));
    let now = host.now();
    host.core
        .create_conversation(
            now,
            NewConversation {
                id: c("c1"),
                owner: "test".into(),
                participants: vec![HumanId::new("100")],
                workspace: "/w/c1".into(),
                embodiment: daimon_core::model::Embodiment {
                    being: "b".into(),
                    embodiment: "e".into(),
                },
                arbiter: false,
            },
        )
        .unwrap();
    host.core
        .select_harness(
            now,
            &c("c1"),
            daimon_core::ids::HarnessName::new("alpha"),
            Some(human()),
            None,
        )
        .unwrap();
    for i in 1..=pauses {
        listens(&mut host, &clock, 10_000);
        clock.advance(if i == pauses { 60_000 } else { 1_200 });
        host.step(std::time::Duration::ZERO).unwrap();
    }
    let now = host.now();
    host.core
        .receive(
            now,
            Incoming {
                conversation: c("c1"),
                author: human(),
                surface: Surface::Telegram,
                kind: InputKind::Text,
                text: "Work on it".into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: "c1".into(),
                    message: None,
                },
                audience: Audience::Everyone,
                dedup: None,
                envelope: None,
                wake: daimon_core::model::WakeClass::Evidence,
            },
        )
        .unwrap();
    host.apply();
    for _ in 0..2_000 {
        if has(&host, r#""op":"commit""#) {
            return (host, clock);
        }
        host.step(std::time::Duration::from_millis(5)).unwrap();
    }
    panic!("the turn did not begin: {:#?}", host.trace);
}

fn has(host: &daimon_core::host::Host, frame: &str) -> bool {
    host.trace.iter().any(|l| l.contains(frame))
}

const INTERRUPT: &str = r#""op":"interrupt""#;

/// The host listens for that long, coming back every second.
fn listens(host: &mut daimon_core::host::Host, clock: &TestClock, ms: u64) {
    for _ in 0..ms / 1_000 {
        clock.advance(1_000);
        host.step(std::time::Duration::ZERO).unwrap();
    }
}

/// CI, 2026-12-22 (`uncertain_on_missing_outcome`): the host's disk stalled
/// for four seconds as a turn began, and its first look at the clock after
/// it interrupted a worker that had been given the turn a moment before. A
/// machine that slept would do the same to every turn. What the host did not
/// listen to is not the worker's silence; what it did listen to is.
#[test]
fn a_long_suspension_does_not_cut_a_turn() {
    let minutes = 60_000;
    for (config, silence) in [
        (config(), config().turn_deadline_ms),
        (CoreConfig::default(), 30 * minutes),
    ] {
        let (mut host, clock) = host_at_work(config);
        listens(&mut host, &clock, silence / 2);
        for asleep in [31 * minutes, 13 * 60 * minutes] {
            clock.advance(asleep);
            host.step(std::time::Duration::ZERO).unwrap();
            assert!(!has(&host, INTERRUPT), "{:#?}", host.trace);
        }
        listens(&mut host, &clock, silence / 2 - 1_000);
        assert!(!has(&host, INTERRUPT), "too early: {:#?}", host.trace);
        listens(&mut host, &clock, 1_000);
        assert!(has(&host, INTERRUPT), "never: {:#?}", host.trace);
    }
}

/// How often the host was held before the turn (second review of #1896: what
/// came before a turn is no part of it).
const HELD_BEFORE: [u32; 3] = [0, 64, 1_000];

/// Review of #1896: what the host listened between its pauses adds up, so a
/// silent turn ends also on a host that is held again and again.
#[test]
fn silence_adds_up_between_pauses() {
    let wait = 25;
    let steps = config().turn_deadline_ms / wait;
    // Without a history the whole limit; with one a shorter, to be quick.
    for (pauses, steps) in HELD_BEFORE.into_iter().zip([steps, steps / 4, steps / 4]) {
        let config = CoreConfig {
            turn_deadline_ms: steps * wait,
            ..config()
        };
        let (mut host, clock) = host_after(pauses, Quiet { deaf: false }, config);
        for i in 1..=steps {
            assert!(!has(&host, INTERRUPT), "{pauses}: cut before step {i}");
            clock.advance(1_200 + wait);
            host.step(std::time::Duration::from_millis(wait)).unwrap();
        }
        assert!(has(&host, INTERRUPT), "{pauses}: never");
    }
}

/// The same for the grace of a stop its worker does not answer.
#[test]
fn a_worker_that_does_not_stop_is_ended_between_pauses() {
    for pauses in HELD_BEFORE {
        let config = CoreConfig {
            interrupt_grace_ms: 5_000,
            turn_deadline_ms: 600_000,
            ..config()
        };
        let (mut host, clock) = host_after(pauses, Quiet { deaf: true }, config);
        let now = host.now();
        host.core.stop(now, &c("c1"), &human()).unwrap();
        host.apply();
        let runs = |host: &daimon_core::host::Host| {
            let turns = host.core.observe().turns;
            assert_eq!(turns.len(), 1);
            turns[0].result.is_none()
        };
        listens(&mut host, &clock, 4_000);
        clock.advance(2_000);
        host.step(std::time::Duration::ZERO).unwrap();
        assert!(runs(&host), "{pauses}: ended before its grace");
        listens(&mut host, &clock, 1_000);
        assert!(!runs(&host), "{pauses}: never ended");
    }
}

/// The core's host was held for that long.
fn held(s: &mut Sim, ms: u64) {
    s.now += ms;
    s.advance(0);
}

/// Review of #1896: a pause does not begin the grace of a stop again.
#[test]
fn the_grace_of_a_stop_adds_up_between_pauses() {
    let config = CoreConfig {
        interrupt_grace_ms: 5_000,
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "Work on it");
    let _ = s.start(&sid);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert!(asked_to_stop(&mut s, &sid));
    held(&mut s, 3_600_000);
    s.advance(4_000);
    held(&mut s, 2_000);
    s.advance(900);
    assert_eq!(s.ended, [], "ended before its grace");
    s.advance(100);
    assert_eq!(s.ended, [sid]);
}

/// Review of #1896: the limit of a whole turn is the same before and after a
/// sign of work, and after a restart.
#[test]
fn a_pause_does_not_count_for_the_limit_of_a_turn() {
    let limited = || CoreConfig {
        turn_max_ms: 30_000,
        ..config()
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(limited(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "loop");
    let (turn, _) = s.start(&sid);
    for _ in 0..3 {
        s.advance(5_000);
        work(&mut s, &sid, &turn);
    }
    held(&mut s, 10_000);
    for _ in 0..2 {
        s.advance(5_000);
        work(&mut s, &sid, &turn);
    }
    s.advance(0);
    assert!(
        !asked_to_stop(&mut s, &sid),
        "35 s, and 25 of them listened"
    );
    // Stored with the next thing that is.
    s.conversation("c2", "alpha");
    let now = s.now;
    drop(s);
    // The next worker is told to stop it only past the limit.
    for (more, over) in [(4_000, false), (5_000, true)] {
        let copy = dir.path().join(format!("{more}.sqlite"));
        std::fs::copy(&path, &copy).unwrap();
        let mut s = Sim::reopen(&copy, limited(), caps(), now);
        s.advance(more);
        s.boot(&sid);
        assert_eq!(asked_to_stop(&mut s, &sid), over, "{more} ms later");
    }
}

/// What the core before the listened clock (c8f3b24e) leaves of a live turn
/// by only opening the store at `now`, compared with that core itself: it is
/// recovering, with a new date to wait until, and what that core does not
/// know is gone. `knew`: this version had opened the store before.
fn earlier_release_opened(path: &std::path::Path, config: &CoreConfig, now: u64, knew: bool) {
    let db = rusqlite::Connection::open(path).unwrap();
    let turns = "UPDATE docs SET body = json_set(json_remove(body, '$.clock'), \
         '$.state', json('{\"state\":\"recovering\"}'), \
         '$.deadline', min(?1, body ->> '$.started_at' + ?2)) WHERE kind = 'turn'";
    let ms = |n: u64| i64::try_from(n).unwrap();
    let until = ms(now + config.turn_deadline_ms);
    assert_eq!(db.execute(turns, [until, ms(config.turn_max_ms)]), Ok(1));
    if !knew {
        let clock = "DELETE FROM meta WHERE key = 'listened_ms'";
        assert_eq!(db.execute(clock, []), Ok(1));
    }
}

/// Third review of #1896: an earlier release that opens the store drops what
/// a turn's time is measured from, and its dates count every pause. So the
/// time begins whole at the next open of this version, and only that once.
#[test]
fn a_version_change_never_cuts_a_turn() {
    let limited = || CoreConfig {
        turn_max_ms: 30_000,
        ..config()
    };
    // What the turn does after the change, and when it is told to stop.
    for (case, told_after) in [("works", 30_000), ("silent", 10_000), ("stopped", 0)] {
        for knew in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("core.sqlite");
            let mut s = Sim::with(limited(), Store::open(&path).unwrap(), caps());
            let sid = s.conversation("c1", "alpha");
            s.say("c1", "loop");
            let (turn, _) = s.start(&sid);
            for _ in 0..2 {
                s.advance(5_000);
                work(&mut s, &sid, &turn);
            }
            if case == "stopped" {
                let t = s.t();
                s.core.stop(t, &c("c1"), &human()).unwrap();
            }
            held(&mut s, 40_000);
            let now = s.now;
            drop(s);
            earlier_release_opened(&path, &limited(), now, knew);
            // Opened twice: only the first open begins its time.
            drop(Sim::reopen(&path, limited(), caps(), now));
            let mut s = Sim::reopen(&path, limited(), caps(), now + 50_000);
            let from = s.now;
            s.event(
                &sid,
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
            // It waits for the worker that has the turn, so it does not say
            // it opened.
            assert!(s.take_open(&sid));
            let told = loop {
                if asked_to_stop(&mut s, &sid) {
                    break s.now - from;
                }
                assert!(s.now - from < 60_000, "{case}, {knew}: never");
                s.advance(100);
                if case == "works" {
                    work(&mut s, &sid, &turn);
                }
            };
            let late = told.checked_sub(told_after);
            assert!(late.is_some_and(|l| l < 200), "{case}, {knew}: {told} ms");
            if case == "stopped" {
                // The worker that has the turn is gone: the stop is done.
                s.event(
                    &sid,
                    AdapterEvent::Opened {
                        native_session: format!("native-{sid}"),
                        identity: daimon_core::contract::IdentityCheck::Attestation {
                            identity: "b@e".into(),
                        },
                        recovered: Vec::new(),
                    },
                );
                assert!(s.obs().turns[0].result.is_some(), "{knew}: goes on");
            }
        }
    }
}

/// Fourth review of #1896: the earlier release asked the turn to stop and the
/// version changed before its worker confirmed. The notice names the cause its
/// row proves; opened again by that release, a row no longer says that it was
/// the limit, nor that it was not, where the clock was set back meanwhile and
/// the new date falls before it.
#[test]
fn a_stop_of_an_earlier_release_tells_its_true_cause() {
    let limited = || CoreConfig {
        turn_max_ms: 30_000,
        ..config()
    };
    let (limit, silence, either) = (
        "the turn reached the limit of 30 seconds",
        "the turn showed no sign of work for 10 seconds",
        "the turn reached a time limit",
    );
    // When that release opened the store again, if it did, after the stop.
    for (works, reopened, said) in [
        (true, None, limit),
        (true, Some(1_000), either),
        (true, Some(-11_000), either),
        (false, None, silence),
        (false, Some(1_000), silence),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(limited(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "loop");
        let (turn, _) = s.start(&sid);
        let started = s.obs().turns[0].started_at.0;
        let mut worked = s.now;
        while !asked_to_stop(&mut s, &sid) {
            if works {
                work(&mut s, &sid, &turn);
                worked = s.now;
            }
            s.advance(5_000);
        }
        let now = s.now;
        drop(s);
        earlier_release_asked(&path, (worked + 10_000).min(started + 30_000));
        if let Some(after) = reopened {
            earlier_release_opened(
                &path,
                &limited(),
                now.checked_add_signed(after).unwrap(),
                true,
            );
        }
        let mut s = Sim::reopen(&path, limited(), caps(), now + 2_000);
        s.event(
            &sid,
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
        assert!(s.take_open(&sid) && asked_to_stop(&mut s, &sid));
        s.event(
            &sid,
            AdapterEvent::Opened {
                native_session: format!("native-{sid}"),
                identity: daimon_core::contract::IdentityCheck::Attestation {
                    identity: "b@e".into(),
                },
                recovered: vec![daimon_core::contract::RecoveredTurn {
                    turn,
                    attempts: Vec::new(),
                    outcome: Some(interrupted("half of it")),
                    stopped_early: None,
                    given: None,
                }],
            },
        );
        let told = texts(&s);
        let why = format!(
            "[This answer is incomplete: {said}, so it was stopped. Ask the same conversation to continue.]"
        );
        assert_eq!(told, ["half of it", &why], "{works}, {reopened:?}");
    }
}

/// The live turn as c8f3b24e leaves it when it asks it to stop at that date
/// (compared with that core itself): running, and waited for until then.
fn earlier_release_asked(path: &std::path::Path, deadline: u64) {
    let db = rusqlite::Connection::open(path).unwrap();
    let turns = "UPDATE docs SET body = json_set(json_remove(body, '$.clock'), \
         '$.deadline', ?1) WHERE kind = 'turn'";
    assert_eq!(db.execute(turns, [i64::try_from(deadline).unwrap()]), Ok(1));
}
