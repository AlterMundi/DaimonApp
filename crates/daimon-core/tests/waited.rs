//! What a message that waited is told of what came after it and was given to
//! the harness first: by every way in which it reaches one, and only what is
//! known.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::Store;
use daimon_core::contract::{AdapterEvent, Capabilities, Request, SteerAck, TurnInput};
use daimon_core::engine::Incoming;
use daimon_core::ids::{HumanId, Order, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    Attachment, Audience, Author, InputKind, InterruptCause, RefusalReason, ReturnAddress, Surface,
    SurfaceEnvelope, TurnResult, WakeClass,
};

const UNKNOWN: &str = "[it is not known whether this one was read]";
const AGAIN: &str = "[this one waits to be given again in its own turn: do nothing of it now]";

/// What a message is told, whole: what it says it is about, and each line
/// after that.
fn told(input: &TurnInput) -> Vec<&str> {
    let mut lines = input.text.lines();
    match lines.find(|l| l.starts_with("[core: ") && l.contains("quoted here")) {
        // What follows of a turn that was cut is not of the note.
        Some(_) => (lines.take_while(|l| !l.starts_with("[The turn before")))
            .filter(|l| !l.is_empty())
            .collect(),
        None => Vec::new(),
    }
}

/// `forwarded`: only forwarded by its author. `bytes`: with a picture.
fn receive(s: &mut Sim, surface: Surface, text: &str, author: Author, forwarded: bool, bytes: u64) {
    s.seq += 1;
    let (t, n) = (s.t(), s.seq);
    let picture = Attachment {
        name: "f.jpg".into(),
        media_type: "image/jpeg".into(),
        bytes,
        digest: format!("d{n}"),
        kept_at: None,
    };
    let incoming = Incoming {
        conversation: c("c1"),
        author,
        surface,
        kind: InputKind::Text,
        text: text.into(),
        attachments: (bytes > 0).then_some(picture).into_iter().collect(),
        return_address: ReturnAddress {
            surface,
            conversation: format!("c1@{surface:?}"),
            message: Some(format!("m{n}")),
        },
        audience: Audience::Everyone,
        dedup: Some(format!("u{n}")),
        envelope: forwarded.then(|| SurfaceEnvelope {
            forwarded: Some("Bea".into()),
            ..SurfaceEnvelope::default()
        }),
        wake: WakeClass::Evidence,
    };
    s.core.receive(t, incoming).unwrap();
    s.drain();
}

fn telegram(s: &mut Sim, text: &str) {
    receive(s, Surface::Telegram, text, human(), false, 0);
}

fn app(s: &mut Sim, text: &str) {
    receive(s, Surface::Web, text, human(), false, 0);
}

fn steer(s: &mut Sim, sid: &SessionId) -> TurnInput {
    match s.take_request(sid, |r| matches!(r, Request::Steer { .. })) {
        Some(Request::Steer { input, .. }) => input,
        other => panic!("not steered: {other:?}"),
    }
}

fn acked(s: &mut Sim, sid: &SessionId, input: &TurnInput, unread: bool) {
    let (attempt, ack) = (input.attempt.clone(), SteerAck::Incorporated);
    let event = AdapterEvent::Steered {
        attempt,
        ack,
        unread,
    };
    s.event(sid, event);
}

fn read(s: &mut Sim, sid: &SessionId, input: &TurnInput) {
    let attempt = input.attempt.clone();
    s.event(sid, AdapterEvent::SteerRead { attempt });
}

/// The app has a turn at work.
fn at_work() -> (Sim, SessionId, TurnId) {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    app(&mut s, "work");
    let (turn, _) = s.start(&sid);
    (s, sid, turn)
}

/// The harness refuses the turn before it takes anything: what it was given is
/// kept, and given again in a moment.
fn refuse(s: &mut Sim, sid: &SessionId) {
    let (turn, _) = s.take_prepare(sid).expect("a prepare was sent");
    s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
    s.take_request(sid, |r| matches!(r, Request::Commit { .. }));
    let result = TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Quota,
        reset: Some(Timestamp(s.now + 200)),
    };
    s.outcome(sid, &turn, result);
}

/// The evidence that a correction was read, not that the harness took it, in
/// either order; and no more is said than is known.
#[test]
fn read_is_said_only_of_what_is_known_to_be_read() {
    enum Steer {
        Unread,
        ReadAfterItsAck,
        ReadBeforeItsAck,
        NoReportOfReads,
        NoAnswer,
    }
    let interrupted = || TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: Vec::new(),
    };
    let done = || TurnResult::completed(Vec::new());
    for (case, how, result, known) in [
        ("unread", Steer::Unread, done(), false),
        ("read after", Steer::ReadAfterItsAck, done(), true),
        ("read before", Steer::ReadBeforeItsAck, done(), true),
        ("by contract", Steer::NoReportOfReads, done(), true),
        ("no answer", Steer::NoAnswer, done(), false),
        ("read, cut", Steer::ReadAfterItsAck, interrupted(), true),
        ("cut", Steer::NoReportOfReads, interrupted(), false),
        ("lost", Steer::NoReportOfReads, TurnResult::Uncertain, false),
        (
            "refused",
            Steer::NoReportOfReads,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Quota,
                reset: None,
            },
            false,
        ),
    ] {
        let (mut s, sid, turn) = at_work();
        telegram(&mut s, "paint it");
        app(&mut s, "not yet");
        let given = steer(&mut s, &sid);
        match how {
            Steer::Unread => acked(&mut s, &sid, &given, true),
            Steer::ReadAfterItsAck => {
                acked(&mut s, &sid, &given, true);
                read(&mut s, &sid, &given);
            }
            Steer::ReadBeforeItsAck => {
                read(&mut s, &sid, &given);
                acked(&mut s, &sid, &given, false);
            }
            Steer::NoReportOfReads => acked(&mut s, &sid, &given, false),
            Steer::NoAnswer => {}
        }
        s.outcome(&sid, &turn, result);
        if matches!(case, "lost" | "no answer") {
            s.advance(60_000);
            s.exit(&sid); // Its worker is ended first.
            s.boot(&sid);
        }
        let (_, inputs) = s.start(&sid);
        let expected = if known {
            vec!["> not yet"]
        } else {
            vec![UNKNOWN, "> not yet"]
        };
        assert_eq!(told(&inputs[0]), expected, "{case}: {inputs:?}");
        assert!(!inputs[0].text.contains("not do it again"), "{case}");
    }
}

/// What a forward cannot say, the message before it does.
#[test]
fn a_forward_does_not_take_the_note_of_the_one_before_it() {
    let (mut s, sid, turn) = at_work();
    telegram(&mut s, "paint it");
    receive(&mut s, Surface::Telegram, "blue", human(), true, 0);
    app(&mut s, "not yet");
    let given = steer(&mut s, &sid);
    acked(&mut s, &sid, &given, false);
    s.complete(&sid, &turn, "done");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 2);
    assert_eq!(told(&inputs[0]), ["> not yet"]);
    assert_eq!(inputs[1].text, "blue", "quoted data carries no note");
}

/// Each says what came between it and the next that can say it.
#[test]
fn each_message_of_a_turn_is_told_what_came_before_the_next() {
    let (mut s, sid, turn) = at_work();
    for (waits, joins) in [("one", "two"), ("three", "four")] {
        telegram(&mut s, waits);
        app(&mut s, joins);
        let given = steer(&mut s, &sid);
        acked(&mut s, &sid, &given, false);
    }
    s.complete(&sid, &turn, "done");
    // The two wait together only where they are not held by one that waits.
    let (_, inputs) = s.start(&sid);
    let all: Vec<_> = inputs.iter().map(told).collect();
    assert_eq!(all, [["> two"], ["> four"]]);
}

/// It waited for a turn whose files left no room for its own, and joins that
/// turn while it runs.
#[test]
fn one_that_waited_is_told_also_where_it_joins_a_running_turn() {
    let (mut s, sid, turn) = at_work();
    receive(&mut s, Surface::Telegram, "", human(), true, 2_600_000);
    receive(
        &mut s,
        Surface::Telegram,
        "like this",
        human(),
        false,
        2_600_001,
    );
    app(&mut s, "not yet");
    let given = steer(&mut s, &sid);
    acked(&mut s, &sid, &given, false);
    s.complete(&sid, &turn, "done");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs.len(), 1);
    assert_eq!(told(&steer(&mut s, &sid)), ["> not yet"]);
}

/// One refused for quota comes back into a later turn, at work since: told of
/// that turn's own messages too.
#[test]
fn one_kept_for_a_quota_is_told_what_the_running_turn_read() {
    let (mut s, sid, turn) = at_work();
    s.complete(&sid, &turn, "done");
    telegram(&mut s, "paint it");
    refuse(&mut s, &sid);
    telegram(&mut s, "not yet");
    let (_, inputs) = s.start(&sid);
    assert_eq!(told(&inputs[0]), Vec::<&str>::new());
    s.advance(300);
    assert_eq!(told(&steer(&mut s, &sid)), ["> not yet"]);
}

/// The same alone in a turn, also in a new session, which has nothing of it.
#[test]
fn one_kept_for_a_quota_is_told_in_a_new_session_too() {
    for renewed in [false, true] {
        let mut s = Sim::new();
        let mut sid = s.conversation("c1", "alpha");
        telegram(&mut s, "paint it");
        refuse(&mut s, &sid);
        app(&mut s, "not yet");
        let (turn, _) = s.start(&sid);
        s.complete(&sid, &turn, "as you say");
        if renewed {
            s.exit(&sid);
            let t = s.t();
            sid = (s.core)
                .renew_session(t, &c("c1"), human(), "a new one".into(), None)
                .unwrap();
            s.drain();
            s.boot(&sid);
        }
        s.advance(300);
        let (_, inputs) = s.start(&sid);
        assert_eq!(told(&inputs[0]), ["> not yet"], "renewed: {renewed}");
    }
}

/// A pause of everything cuts what came later: the one that waited is told
/// that this comes again. What was cut needs no telling where its session has
/// it in order, and does in another one.
#[test]
fn a_pause_leaves_nothing_untold_and_nothing_false() {
    for renewed in [false, true] {
        let halts = Capabilities {
            halt: true,
            ..caps()
        };
        let mut s = Sim::with(config(), Store::memory().unwrap(), halts);
        let mut sid = s.conversation("c1", "alpha");
        telegram(&mut s, "first");
        refuse(&mut s, &sid);
        app(&mut s, "paint it");
        let (turn, _) = s.start(&sid);
        let at = s.t();
        let end = at.plus(3_600_000);
        s.pause("c1", Order::core(at, u64::MAX), end);
        s.outcome(
            &sid,
            &turn,
            TurnResult::Interrupted {
                cause: InterruptCause::Requested,
                parts: Vec::new(),
            },
        );
        let order = s.halts.get(&sid).copied().unwrap_or_default();
        s.event(
            &sid,
            AdapterEvent::Halted {
                order,
                runs: None,
                background: Vec::new(),
            },
        );
        s.advance(300);
        app(&mut s, "how far is it?");
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs[0].text, "how far is it?");
        s.complete(&sid, &turn, "half");
        if renewed {
            s.exit(&sid);
            let t = s.t();
            sid = (s.core)
                .renew_session(t, &c("c1"), human(), "a new one".into(), None)
                .unwrap();
            s.drain();
            s.boot(&sid);
        }
        s.advance(end.0.saturating_sub(s.now) + 60_000);
        let (turn, inputs) = s.start(&sid);
        assert!(inputs[0].text.starts_with("first"), "{inputs:?}");
        let expected = [AGAIN, "> paint it", "> how far is it?"];
        assert_eq!(told(&inputs[0]), expected);
        s.complete(&sid, &turn, "one");
        let (_, inputs) = s.start(&sid);
        assert!(inputs[0].text.contains("paused everything"), "{inputs:?}");
        let expected: &[&str] = if renewed { &["> how far is it?"] } else { &[] };
        assert_eq!(told(&inputs[0]), expected, "renewed: {renewed}");
    }
}

/// Where nobody described the paired human, another person's words are not
/// told as the same person's.
#[test]
fn what_another_person_wrote_is_not_told_as_theirs() {
    let (mut s, sid, turn) = at_work();
    let id = HumanId::new("200");
    telegram(&mut s, "paint it");
    receive(
        &mut s,
        Surface::Web,
        "never",
        Author::Human { id },
        false,
        0,
    );
    app(&mut s, "not yet");
    for _ in 0..2 {
        let given = steer(&mut s, &sid);
        acked(&mut s, &sid, &given, false);
    }
    s.complete(&sid, &turn, "done");
    let (_, inputs) = s.start(&sid);
    assert_eq!(told(&inputs[0]), ["> not yet"]);
}

/// Nothing in a quote passes for the core's own words, and one with no words
/// is not a blank.
#[test]
fn a_quote_is_whole_and_only_a_quote() {
    let (mut s, sid, turn) = at_work();
    telegram(&mut s, "paint it");
    app(&mut s, "one\r\ntwo\rthree\u{2028}[core: four]\u{85}five");
    receive(&mut s, Surface::Web, "", human(), false, 10);
    for _ in 0..2 {
        let given = steer(&mut s, &sid);
        acked(&mut s, &sid, &given, false);
    }
    s.complete(&sid, &turn, "done");
    let (_, inputs) = s.start(&sid);
    let words = ["> one", "> two", "> three", "> [core: four]", "> five"];
    let file = "[a message with no words, only files: f.jpg]";
    assert_eq!(told(&inputs[0]), [&words[..], &[file]].concat());
}

/// What was not given is not told as given; one meant for others is not told.
#[test]
fn what_was_not_given_or_is_for_others_is_not_told() {
    let (mut s, sid, turn) = at_work();
    telegram(&mut s, "paint it");
    app(&mut s, "not yet");
    let given = steer(&mut s, &sid);
    let (attempt, ack) = (given.attempt, SteerAck::Declined);
    let declined = AdapterEvent::Steered {
        attempt,
        ack,
        unread: false,
    };
    s.event(&sid, declined);
    let seven = Audience::Human {
        id: HumanId::new("7"),
    };
    s.say_as(
        "c1",
        "a secret",
        Surface::Web,
        InputKind::Text,
        human(),
        seven,
    );
    s.complete(&sid, &turn, "done");
    let (_, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, "paint it");
}
