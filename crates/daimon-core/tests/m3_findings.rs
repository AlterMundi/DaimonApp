//! Core regressions found by the production adapters (M3). The reference
//! adapter's timing never produced them; the native fixtures did.

mod common;

use common::{Sim, c};
use daimon_core::contract::{AdapterEvent, ControllerOp, Request, SteerAck};
use daimon_core::ids::RequestId;
use daimon_core::model::{ConsultScope, Visibility};

/// F14: a consultation that returns before the turn that opened it ends.
/// That turn's text ("consulting...") is not the answer; the human original
/// is answered once, by the turn that covers the return.
#[test]
fn f14_consultation_returning_before_its_turn_ends() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let arb = s.conversation_as("arbiter", "alpha", true);
    let t = s.t();
    s.core
        .set_reachable(t, &c("c1"), vec![c("arbiter")])
        .unwrap();
    let ask = s.say("c1", "is this fair?");
    let (t0, _) = s.start(&sid);
    s.event(
        &sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("call-1"),
            turn: Some(t0.clone()),
            op: ControllerOp::Consult {
                to: c("arbiter"),
                question: "is this fair?".into(),
                scope: ConsultScope::Arbiter,
                visibility: Visibility::Private,
                project: None,
            },
        },
    );
    // The arbiter answers while the asking turn still runs.
    let (ta, _) = s.start(&arb);
    s.complete(&arb, &ta, "fair");
    // The return may be offered to the running turn: decline it.
    while let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    {
        s.event(
            &sid,
            AdapterEvent::Steered {
                attempt: input.attempt,
                ack: SteerAck::Declined,
                unread: false,
            },
        );
    }
    s.complete(&sid, &t0, "consulting; I will answer when it returns");
    assert_eq!(
        s.original(&ask).answers,
        0,
        "the consulting text answered the human"
    );
    let (t1, inputs) = s.start(&sid);
    assert!(!inputs.is_empty());
    s.complete(&sid, &t1, "it is fair");
    assert_eq!(s.original(&ask).answers, 1);
}

/// F8: one move at a time, for the answer to one of two would leave it
/// unknown where the session is. What says another place answers nothing.
#[test]
fn f8_a_move_waits_for_the_answer_to_the_one_before() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let cd = |s: &mut Sim, to: &str| {
        let t = s.t();
        let done = s.core.relocate(t, &c("c1"), to.into());
        s.drain();
        done.map_err(|e| e.to_string())
    };
    let moving = |s: &Sim| s.obs().conversations[0].relocating_to.clone();
    cd(&mut s, "/w/a").unwrap();
    let refused = cd(&mut s, "/w/b").unwrap_err();
    assert!(
        refused.contains("asked to move to /w/a and has not answered yet"),
        "{refused}"
    );
    assert!(s.core.check_relocate(&c("c1")).is_err());
    let failed = |of: &str| AdapterEvent::RelocateFailed {
        reason: "refused".into(),
        workspace: Some(of.into()),
    };
    s.event(&sid, failed("/w/b"));
    assert_eq!(moving(&s).as_deref(), Some("/w/a"));
    s.event(&sid, failed("/w/a"));
    cd(&mut s, "/w/b").unwrap();
    // The worker that was asked goes, and the move with it.
    s.exit(&sid);
    assert_eq!(moving(&s), None);
    // With none up it is only written down: the last one counts.
    cd(&mut s, "/w/c").unwrap();
    cd(&mut s, "/w/d").unwrap();
    s.boot(&sid);
    let asked = s.take_request(
        &sid,
        |r| matches!(r, Request::Relocate { workspace } if workspace == "/w/d"),
    );
    assert!(asked.is_some());
    let workspace = "/w/d".into();
    s.event(&sid, AdapterEvent::Relocated { workspace });
    assert_eq!(s.obs().conversations[0].workspace, "/w/d");
}

/// F9: a move that did not happen leaves the conversation where it was, and
/// it serves there. One whose session is not there either serves nothing until
/// it opens again.
#[test]
fn f9_a_failed_relocation_leaves_the_conversation_where_it_was() {
    for (lost, gone) in [(false, false), (true, false), (true, true)] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "before");
        s.serve(&sid, "it ran");
        let t = s.t();
        s.core.relocate(t, &c("c1"), "/w/a".into()).unwrap();
        let hello = s.say("c1", "hello");
        s.event(
            &sid,
            AdapterEvent::RelocateFailed {
                reason: "the harness did not confirm the move".into(),
                workspace: Some("/w/a".into()),
            },
        );
        let seen = s.obs().conversations.remove(0);
        assert_eq!(
            (seen.workspace.as_str(), seen.relocating_to),
            ("/w/c1", None)
        );
        if lost {
            s.event(
                &sid,
                AdapterEvent::OpenFailed {
                    holder: None,
                    reason: "nor open again where it was".into(),
                    ended: gone,
                    account: false,
                    gone,
                    waits: false,
                },
            );
            assert_eq!(s.core.sessions(&c("c1")).unwrap()[0].state, "fenced");
            let (turn, _) = s.take_prepare(&sid).expect("a prepare");
            s.event(&sid, AdapterEvent::Prepared { turn });
            let commits = |r: &Request| matches!(r, Request::Commit { .. });
            assert!(s.take_request(&sid, commits).is_none());
            assert_eq!(s.outcome_of(&hello), "queued");
            s.advance(1_000);
            assert!(s.ended.contains(&sid));
            s.exit(&sid);
            s.boot(&sid);
        }
        s.serve(&sid, "here");
        assert_eq!(s.outcome_of(&hello), "settled");
    }
}

/// J2 `expired_permits` / F11: a refused identity binding fences the
/// sessions served as that embodiment; a renewed binding lifts the fence
/// and the original kept meanwhile is served.
#[test]
fn f11_renewed_binding_serves_again() {
    let mut config = common::config();
    config.require_binding = true;
    let mut s = Sim::with(
        config,
        daimon_core::Store::memory().unwrap(),
        common::caps(),
    );
    let e = daimon_core::model::Embodiment {
        being: "b".into(),
        embodiment: "e".into(),
    };
    let t = s.t();
    s.core.record_binding(t, &e, true).unwrap();
    s.drain();
    let sid = s.conversation("c1", "alpha");
    let t = s.t();
    s.core.record_binding(t, &e, false).unwrap();
    s.drain();
    let id = s.say("c1", "while refused");
    assert!(
        s.take_prepare(&sid).is_none(),
        "served while the identity was refused"
    );
    let t = s.t();
    s.core.record_binding(t, &e, true).unwrap();
    s.drain();
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "served");
    assert_eq!(s.original(&id).answers, 1);
}

/// J4 (review M3-3): an adapter that cannot mark parts by audience never
/// gets originals of different audiences in one turn, by submit or steer.
#[test]
fn j4_audiences_kept_apart_without_part_audiences() {
    use daimon_core::model::{Audience, InputKind, Surface};
    let caps = daimon_core::contract::Capabilities {
        part_audiences: false,
        ..common::caps()
    };
    let mut s = Sim::with(
        common::config(),
        daimon_core::Store::memory().unwrap(),
        caps,
    );
    let sid = s.conversation("c1", "alpha");
    let public = s.say("c1", "for everyone");
    let private = s.say_as(
        "c1",
        "for 7",
        Surface::Web,
        InputKind::Text,
        common::human(),
        Audience::Human {
            id: daimon_core::ids::HumanId::new("7"),
        },
    );
    let (t0, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1, "two audiences in one turn");
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "an original of another audience was steered into the turn"
    );
    s.complete(&sid, &t0, "public answer");
    let (t1, inputs) = s.start(&sid);
    assert_eq!(inputs[0].original, private);
    s.complete(&sid, &t1, "private answer");
    assert_eq!(s.original(&public).answers, 1);
    assert_eq!(s.original(&private).answers, 1);
}

/// J4 (review M3 r2, point 1): a continuation starts with no originals; its
/// audience is fixed (everyone) before any acknowledgement, so originals of
/// two audiences arriving before the first steer is acknowledged never share
/// it, in drafts or answers.
#[test]
fn continuation_audience_fixed_before_first_ack() {
    use daimon_core::contract::ContinuationDecision;
    use daimon_core::model::{Audience, InputKind, Surface};
    let caps = daimon_core::contract::Capabilities {
        part_audiences: false,
        ..common::caps()
    };
    let mut s = Sim::with(
        common::config(),
        daimon_core::Store::memory().unwrap(),
        caps,
    );
    let sid = s.conversation("c1", "alpha");
    // A turn just served: its stop hook asks for the goal's continuation
    // (on an idle conversation the core would start its own at once).
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    let goal = s
        .core
        .set_goal(t, &c("c1"), "write".into(), common::human())
        .unwrap();
    s.drain();
    s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r"),
            goal_revision: goal.revision,
        },
    );
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { turn, .. },
        ..
    }) = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
    else {
        panic!("continuation not granted");
    };
    let seven = Audience::Human {
        id: daimon_core::ids::HumanId::new("7"),
    };
    let private = s.say_as(
        "c1",
        "for 7 only",
        Surface::Web,
        InputKind::Text,
        common::human(),
        seven.clone(),
    );
    let public = s.say("c1", "for everyone");
    let mut steered = Vec::new();
    while let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    {
        steered.push(input);
    }
    assert_eq!(steered.len(), 1, "both audiences offered to one turn");
    assert_eq!(steered[0].original, public);
    s.event(
        &sid,
        AdapterEvent::Steered {
            attempt: steered[0].attempt.clone(),
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
    s.event(
        &sid,
        AdapterEvent::Progress {
            turn: turn.clone(),
            text: "drafting".into(),
        },
    );
    s.complete(&sid, &turn, "continued, with the public message");
    let (t1, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].original, private);
    s.complete(&sid, &t1, "private answer");
    let o = s.obs();
    // Drafts are projected from a turn to its originals' destinations: the
    // continuation never covered the private original.
    let cont = o
        .turns
        .iter()
        .find(|t| t.id == turn)
        .expect("continuation turn");
    assert!(
        !cont.originals.contains(&private),
        "the private original joined the continuation"
    );
    assert!(cont.originals.contains(&public));
    for d in &o.deliveries {
        if d.covers.contains(&private) {
            assert_eq!(
                d.audience, seven,
                "the private original reached {:?}",
                d.audience
            );
            assert_ne!(
                d.turn.as_ref(),
                Some(&turn),
                "the private original was in the continuation"
            );
        }
        if d.turn.as_ref() == Some(&turn) {
            assert_eq!(d.audience, Audience::Everyone);
        }
    }
    assert_eq!(s.original(&public).answers, 1);
    assert_eq!(s.original(&private).answers, 1);
}

/// `SabioAstra` r3 #1797-3: a Web original and a Telegram original of the same
/// audience never share a turn, by submit or steer: the app's answer is never
/// also posted to Telegram, nor the reverse.
#[test]
fn originals_for_two_destinations_never_share_a_turn() {
    use daimon_core::model::{Audience, InputKind, Surface};
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let web = |s: &mut Sim, text: &str| {
        s.say_as(
            "c1",
            text,
            Surface::Web,
            InputKind::Text,
            common::human(),
            Audience::Everyone,
        )
    };
    // Both queued before the turn starts: one turn each.
    let telegram = s.say("c1", "from Telegram");
    let app = web(&mut s, "from the app");
    let (t0, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1, "two destinations in one turn");
    assert_eq!(inputs[0].original, telegram);
    // One more from the app while the Telegram turn runs: not steered in.
    let later = web(&mut s, "and this");
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "an original for another destination was steered into the turn"
    );
    s.complete(&sid, &t0, "telegram answer");
    let (t1, inputs) = s.start(&sid);
    let mut taken: Vec<_> = inputs.iter().map(|i| i.original.clone()).collect();
    taken.sort();
    let mut expected = vec![app.clone(), later.clone()];
    expected.sort();
    assert_eq!(taken, expected, "the app's originals share their own turn");
    s.complete(&sid, &t1, "app answer");
    for (original, surface, text) in [
        (&telegram, Surface::Telegram, "telegram answer"),
        (&app, Surface::Web, "app answer"),
        (&later, Surface::Web, "app answer"),
    ] {
        assert_eq!(s.original(original).answers, 1);
        let to: Vec<_> = s
            .obs()
            .deliveries
            .into_iter()
            .filter(|d| d.covers.contains(original))
            .map(|d| (d.destination.surface, d.text))
            .collect();
        assert_eq!(to, vec![(surface, text.to_string())], "{original:?}");
    }
}

/// What a person writes goes in two queues, each in the order admitted. Into
/// the running turn, at once, what is written where it answers, also while an
/// earlier one for another place waits. Everything else, of every surface, into
/// the next turns, where none passes an earlier one. One that waited is told
/// what came after it and was read before. A message that is not queued any
/// more holds nothing.
#[test]
fn a_persons_messages_go_in_two_queues() {
    use daimon_core::model::{Audience, InputKind, RefusalReason, Surface, TurnResult};
    let web = |s: &mut Sim, text: &str| {
        let (kind, by) = (InputKind::Text, common::human());
        s.say_as("c1", text, Surface::Web, kind, by, Audience::Everyone)
    };
    let inputs = |i: &[daimon_core::contract::TurnInput]| -> Vec<_> {
        i.iter().map(|i| i.original.clone()).collect()
    };
    // What the running turn is offered, each answered with `ack`.
    let steers = |s: &mut Sim, sid: &_, ack: SteerAck| {
        let mut given = Vec::new();
        while let Some(Request::Steer { input, .. }) =
            s.take_request(sid, |r| matches!(r, Request::Steer { .. }))
        {
            let attempt = input.attempt;
            let unread = false;
            s.event(
                sid,
                AdapterEvent::Steered {
                    attempt,
                    ack,
                    unread,
                },
            );
            given.push(input.original);
        }
        given
    };
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    // Queued together: the turn has the place of the first one, and what waits
    // for that place joins it as soon as it runs.
    let first = web(&mut s, "app 1");
    let second = s.say("c1", "telegram 2");
    let third = web(&mut s, "app 3");
    let (turn, given) = s.start(&sid);
    assert_eq!(inputs(&given), [first]);
    assert_eq!(steers(&mut s, &sid, SteerAck::Incorporated), [third]);
    // So does one written now, with the other still waiting.
    let fourth = web(&mut s, "app 4");
    assert_eq!(steers(&mut s, &sid, SteerAck::Incorporated), [fourth]);
    // Declined by this turn, one does not close it to what follows (F13).
    let declined = web(&mut s, "app 5");
    let given = steers(&mut s, &sid, SteerAck::Declined);
    assert_eq!(given, std::slice::from_ref(&declined));
    let sixth = web(&mut s, "app 6");
    assert_eq!(steers(&mut s, &sid, SteerAck::Incorporated), [sixth]);
    s.complete(&sid, &turn, "one");
    // The next turn is the one that waited, not a later one. It is told what
    // was read before it, and only that.
    let (turn, given) = s.start(&sid);
    assert_eq!(inputs(&given), [second]);
    let text = &given[0].text;
    let quoted: Vec<&str> = text.lines().filter(|l| l.starts_with('>')).collect();
    assert!(text.starts_with("telegram 2\n[core: "), "{text}");
    assert_eq!(quoted, ["> app 3", "> app 4", "> app 6"]);
    s.complete(&sid, &turn, "two");
    let (turn, given) = s.start(&sid);
    assert_eq!(inputs(&given), [declined]);
    assert!(given[0].text.ends_with("> app 6"), "{}", given[0].text);
    // One of which nobody knows is not in the queue: what is written after it
    // goes on, with nothing to be told.
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Quota,
            reset: None,
        },
    );
    let later = s.say("c1", "telegram 7");
    let (_, given) = s.start(&sid);
    assert_eq!(inputs(&given), [later]);
    assert_eq!(given[0].text, "telegram 7");
}

/// Between turns, no message passes an earlier one: here the harness takes
/// nothing into a running turn.
#[test]
fn between_turns_no_message_passes_an_earlier_one() {
    use daimon_core::model::{Audience, InputKind, Surface};
    let mut s = Sim::new();
    s.default_caps.steer = false;
    let sid = s.conversation("c1", "alpha");
    let mut written = Vec::new();
    for (n, place) in "ATAAT".chars().enumerate() {
        let surface = match place {
            'A' => Surface::Web,
            _ => Surface::Telegram,
        };
        let (text, kind) = (format!("message {n}"), InputKind::Text);
        let everyone = Audience::Everyone;
        written.push(s.say_as("c1", &text, surface, kind, common::human(), everyone));
    }
    let mut read = Vec::new();
    // One turn each, but the two of the app together.
    for _ in 0..4 {
        let (turn, given) = s.start(&sid);
        assert!(given.iter().all(|i| !i.text.contains("[core: ")));
        read.extend(given.into_iter().map(|i| i.original));
        s.complete(&sid, &turn, "done");
    }
    assert_eq!(read, written);
}

/// `SabioAstra` r4 #1797-2: a continuation starts with no originals. A web and
/// a Telegram original arriving before the first acknowledgement are never
/// both steered into it: the first offer fixes its destination, and the
/// answer is published in one place only.
#[test]
fn continuation_destination_fixed_by_the_first_offer() {
    use daimon_core::contract::ContinuationDecision;
    use daimon_core::model::{Audience, InputKind, Surface};
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    // A turn just served: its stop hook asks for the goal's continuation
    // (on an idle conversation the core would start its own at once).
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    let goal = s
        .core
        .set_goal(t, &c("c1"), "write".into(), common::human())
        .unwrap();
    s.drain();
    s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r"),
            goal_revision: goal.revision,
        },
    );
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { turn, .. },
        ..
    }) = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
    else {
        panic!("continuation not granted");
    };
    let app = s.say_as(
        "c1",
        "from the app",
        Surface::Web,
        InputKind::Text,
        common::human(),
        Audience::Everyone,
    );
    let telegram = s.say("c1", "from Telegram");
    let mut steered = Vec::new();
    while let Some(Request::Steer { input, .. }) =
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
    {
        steered.push(input);
    }
    assert_eq!(
        steered.len(),
        1,
        "two destinations offered to one continuation"
    );
    assert_eq!(steered[0].original, app);
    s.event(
        &sid,
        AdapterEvent::Steered {
            attempt: steered[0].attempt.clone(),
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
    s.complete(&sid, &turn, "continued, for the app");
    let (t1, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].original, telegram);
    s.complete(&sid, &t1, "telegram answer");
    for (original, surface) in [(&app, Surface::Web), (&telegram, Surface::Telegram)] {
        let to: Vec<_> = s
            .obs()
            .deliveries
            .into_iter()
            .filter(|d| d.covers.contains(original))
            .map(|d| d.destination.surface)
            .collect();
        assert_eq!(to, vec![surface], "{original:?}");
        assert_eq!(s.original(original).answers, 1);
    }
    for d in s.obs().deliveries {
        if d.turn.as_ref() == Some(&turn) {
            assert_eq!(
                d.destination.surface,
                Surface::Web,
                "the continuation answered elsewhere"
            );
        }
    }
}

/// `SabioAstra` r6 #1797-2: a spoken interruption interrupts only the turn
/// that ran when the person asked; what they say next is never steered into
/// it and gets the next turn once the adapter confirms the interruption. No
/// Stop or Resume is involved, so nothing is held behind a pause, and a
/// later human Stop stays.
#[test]
fn an_interruption_gives_the_next_request_its_own_turn() {
    use daimon_core::model::{Audience, InputKind, InterruptCause, Surface, TurnResult};
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "write the long report");
    let (t0, _) = s.start(&sid);
    let asked = s.t();
    s.advance(10);
    let now = s.t();
    assert!(s.core.interrupt_turn(now, &c("c1"), asked).unwrap());
    s.drain();
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Interrupt { .. }))
            .is_some(),
        "the running turn was not asked to stop"
    );
    let next = s.say_as(
        "c1",
        "instead, tell me the status",
        Surface::Web,
        InputKind::VoiceTranscript,
        common::human(),
        Audience::Everyone,
    );
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "the request was steered into the turn being interrupted"
    );
    s.outcome(
        &sid,
        &t0,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    s.advance(10_000);
    let (t1, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].original, next);
    assert!(
        !s.core.stopped(&c("c1")),
        "the interruption stopped the conversation"
    );
    // A turn that started after the person asked is not the one they meant.
    let now = s.t();
    assert!(!s.core.interrupt_turn(now, &c("c1"), asked).unwrap());
    // A human Stop afterwards is never lifted by an interruption.
    let now = s.t();
    s.core.stop(now, &c("c1"), &common::human()).unwrap();
    s.drain();
    let now = s.t();
    s.core.interrupt_turn(now, &c("c1"), now).unwrap();
    s.outcome(
        &sid,
        &t1,
        TurnResult::interrupted(InterruptCause::Requested),
    );
    assert!(s.core.stopped(&c("c1")));
}
