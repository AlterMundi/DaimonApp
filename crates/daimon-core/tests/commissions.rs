//! Commissions: work handed over is not forgotten. A consultation stays open
//! until somebody closes it with a report (or a declaration); external work
//! comes back as a result; what nobody closes is checked, ever more rarely,
//! and at the end blocked and shown to the human. One record, one clock.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, BackgroundSupport, Capabilities, ContinuationDecision, ControllerOp,
    ControllerRefusal, ControllerReply, Request, SteerAck, TaskEnded, TurnInput, WaitCondition,
};
use daimon_core::engine::{Ended, Incoming, Watch};
use daimon_core::ids::{HumanId, RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    Audience, Author, CommissionState, ConsultScope, Consultation, ConsultationState, DeliveryKind,
    InputKind, InterruptCause, RefusalReason, ReportState, ReturnAddress, Surface, TurnResult,
    Visibility, WakeClass,
};
use daimon_core::{Core, Store};
use serde_json::json;

/// The first check, in these tests.
const CHECK: u64 = 60_000;

fn call(s: &mut Sim, sid: &SessionId, turn: Option<&TurnId>, op: ControllerOp) -> ControllerReply {
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: turn.cloned(),
            op,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no reply: {other:?}"),
    }
}

fn file(path: &str) -> WaitCondition {
    WaitCondition::File { path: path.into() }
}

/// A worker whose own check date does not come in the test.
fn worker(s: &mut Sim, sid: &SessionId, turn: &TurnId, label: &str, path: &str) -> String {
    checked(s, sid, turn, label, path, Some(40 * 24 * 3_600_000 / 6))
}

fn checked(
    s: &mut Sim,
    sid: &SessionId,
    turn: &TurnId,
    label: &str,
    path: &str,
    check_ms: Option<u64>,
) -> String {
    let op = ControllerOp::Worker {
        label: label.into(),
        on: file(path),
        check_ms,
        every_ms: None,
    };
    match call(s, sid, Some(turn), op) {
        ControllerReply::Ok {
            consultation: Some(id),
            ..
        } => id.0,
        other => panic!("not registered: {other:?}"),
    }
}

fn report(
    s: &mut Sim,
    sid: &SessionId,
    turn: Option<&TurnId>,
    id: &str,
    state: ReportState,
    text: &str,
) -> ControllerReply {
    let op = ControllerOp::Report {
        commission: id.into(),
        state,
        text: text.into(),
    };
    call(s, sid, turn, op)
}

/// The host's look at the files of the waits: the ones in `there` hold.
fn look(s: &mut Sim, there: &[(&str, &str)]) {
    for _ in 0..16 {
        let Some((conversation, check, watch)) = s.watches.pop() else {
            s.advance(0);
            if s.watches.is_empty() {
                return;
            }
            continue;
        };
        let Watch::File { path, .. } = watch else {
            panic!("{watch:?}");
        };
        let found = there.iter().find(|(p, _)| *p == path);
        let t = s.t();
        let evidence = found.map(|(p, code)| format!("{p} is there, exit code {code}"));
        s.core
            .watched(t, &conversation, check, Ok(evidence))
            .unwrap();
        s.drain();
    }
    panic!("the waits are checked without rest");
}

/// The text of the one input of the pending turn, which is then committed.
fn next(s: &mut Sim, sid: &SessionId) -> Option<(TurnId, TurnInput)> {
    s.sent
        .iter()
        .any(|(of, r)| of == sid && matches!(r, Request::Prepare { .. }))
        .then(|| {
            let (turn, mut inputs) = s.start(sid);
            assert_eq!(inputs.len(), 1, "{inputs:?}");
            (turn, inputs.remove(0))
        })
}

fn commission(s: &Sim, id: &str) -> Consultation {
    let all = s.obs().consultations;
    all.into_iter()
        .find(|c| c.id.as_str() == id)
        .unwrap_or_else(|| panic!("no commission {id}"))
}

fn stand(s: &Sim, id: &str) -> (CommissionState, bool) {
    let c = commission(s, id);
    (c.stand(), c.state == ConsultationState::Open)
}

fn shown(s: &Sim, what: &str) -> usize {
    let all = s.obs().deliveries;
    all.iter()
        .filter(|d| d.kind == DeliveryKind::Notice && d.text.contains(what))
        .count()
}

fn with(caps: Capabilities) -> Sim {
    Sim::with(config(), Store::memory().unwrap(), caps)
}

// ---- journey B: external work ------------------------------------------

/// Two workers of one conversation end at different times, with no goal and
/// no message in between, and the core restarts in the middle: each end wakes
/// the owner, which checks it and starts the next one.
#[test]
fn two_workers_end_at_different_times_across_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "do both");
    let (turn, _) = s.start(&sid);
    let a = worker(&mut s, &sid, &turn, "part A", "/w/a.done");
    let b = worker(&mut s, &sid, &turn, "part B", "/w/b.done");
    s.complete(&sid, &turn, "both run");
    look(&mut s, &[]);
    assert!(next(&mut s, &sid).is_none(), "nothing ended yet");

    s.advance(31_000);
    look(&mut s, &[("/w/a.done", "0")]);
    let (turn, input) = next(&mut s, &sid).expect("A's end wakes its owner");
    assert!(
        input.text.contains("«part A»") && input.text.contains("exit code 0"),
        "{}",
        input.text
    );
    assert_eq!(stand(&s, &a), (CommissionState::Done, false));
    assert_eq!(stand(&s, &b), (CommissionState::Asked, true));
    // It hands the next step on.
    let a2 = worker(&mut s, &sid, &turn, "part A, second step", "/w/a2.done");
    s.complete(&sid, &turn, "A checked; its second step runs");

    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now + 5_000);
    s.boot(&sid);
    assert!(next(&mut s, &sid).is_none(), "nothing is told twice");
    s.advance(31_000);
    look(&mut s, &[("/w/a.done", "0"), ("/w/b.done", "2")]);
    let (turn, input) = next(&mut s, &sid).expect("B's end wakes its owner");
    assert!(
        input.text.contains("«part B»") && input.text.contains("exit code 2"),
        "{}",
        input.text
    );
    s.complete(&sid, &turn, "B failed: told");
    s.advance(31_000);
    look(&mut s, &[("/w/a2.done", "0")]);
    let (turn, input) = next(&mut s, &sid).expect("the second step's end too");
    assert!(input.text.contains("second step"), "{}", input.text);
    s.complete(&sid, &turn, "all done");
    for id in [&a, &b, &a2] {
        assert!(!stand(&s, id).1, "{id} is closed");
    }
    // Nothing is left to check, nor to say.
    s.advance(30 * 24 * 3_600_000);
    look(&mut s, &[]);
    assert!(next(&mut s, &sid).is_none());
}

/// The answer to the human goes where they asked, also when it comes with the
/// end of the work, and the human's own message is not left open.
#[test]
fn a_workers_end_answers_where_the_human_asked() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let asked = s.say("c1", "run the tests");
    let (turn, _) = s.start(&sid);
    worker(&mut s, &sid, &turn, "tests", "/w/t.done");
    s.complete(&sid, &turn, "they run");
    look(&mut s, &[("/w/t.done", "0")]);
    let (turn, _) = next(&mut s, &sid).unwrap();
    s.complete(&sid, &turn, "all pass");
    let view = s.obs();
    let last = view.deliveries.iter().find(|d| d.text == "all pass");
    let last = last.expect("delivered");
    assert_eq!(
        last.destination.surface,
        daimon_core::model::Surface::Telegram
    );
    assert!(last.covers.contains(&asked));
    assert!(view.originals.iter().all(|o| o.outcome != "accepted"));
}

/// A worker that ended before it was registered is found at the first look:
/// its mark counts whatever its age.
#[test]
fn an_end_before_the_registration_counts() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "go");
    let (turn, _) = s.start(&sid);
    worker(&mut s, &sid, &turn, "quick", "/w/q.done");
    s.complete(&sid, &turn, "started");
    s.advance(0);
    let looked: Vec<(Timestamp, bool)> = s
        .watches
        .iter()
        .map(|(_, _, w)| match w {
            Watch::File { since, filling, .. } => (*since, *filling),
            Watch::Unit { .. } => panic!("{w:?}"),
        })
        .collect();
    assert_eq!(
        looked,
        [(Timestamp(0), true)],
        "older than its registration counts, but not before its code is written"
    );
    look(&mut s, &[("/w/q.done", "0")]);
    assert!(next(&mut s, &sid).is_some());
}

/// A worker that never ends: its owner is told ever more rarely, a bounded
/// number of times; then it is blocked and shown to the human. Its end still
/// comes back if it happens, and its owner can close it by itself.
#[test]
fn a_worker_that_never_ends_is_blocked_and_shown() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "go");
    let (turn, _) = s.start(&sid);
    let id = checked(&mut s, &sid, &turn, "stuck", "/w/never", None);
    let other = checked(&mut s, &sid, &turn, "stuck too", "/w/late", None);
    s.complete(&sid, &turn, "started");
    let mut at: Vec<u64> = Vec::new();
    let began = s.now;
    for _ in 0..200 {
        s.advance(CHECK / 4);
        look(&mut s, &[]);
        while s
            .sent
            .iter()
            .any(|(_, r)| matches!(r, Request::Prepare { .. }))
        {
            let (turn, inputs) = s.start(&sid);
            let named = format!("ommission {id},");
            if inputs.iter().any(|i| i.text.contains(&named)) {
                at.push((s.now - began) / CHECK);
            }
            s.complete(&sid, &turn, "still running");
        }
    }
    // After 1, 1+2, 1+2+4 and 1+2+4+8 times the first.
    assert_eq!(at, [1, 3, 7, 15], "each check comes twice as late");
    assert_eq!(stand(&s, &id), (CommissionState::Blocked, true));
    assert_eq!(shown(&s, &format!("Blocked: commission {id}")), 1);
    // The person can read them again for as long as they stay blocked.
    let waits = s.core.blocked_commissions(&c("c1"));
    assert_eq!(waits.len(), 2, "{waits:?}");
    assert!(
        waits
            .iter()
            .any(|w| w.id.0 == id && w.why == "checked 4 times and not finished"),
        "{waits:?}"
    );
    // The exits: its end, or its owner's word.
    look(&mut s, &[("/w/late", "0")]);
    s.advance(3_700_000);
    look(&mut s, &[("/w/late", "0")]);
    let (turn, input) = next(&mut s, &sid).expect("a late end still comes back");
    assert!(input.text.contains("stuck too"), "{}", input.text);
    let reply = report(
        &mut s,
        &sid,
        Some(&turn),
        &id,
        ReportState::Declined,
        "killed it",
    );
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&sid, &turn, "closed");
    assert_eq!(stand(&s, &id), (CommissionState::Declined, false));
    assert_eq!(stand(&s, &other), (CommissionState::Done, false));
    assert!(s.core.blocked_commissions(&c("c1")).is_empty());
}

// ---- what waits for the person ------------------------------------------

fn for_person(s: &mut Sim, sid: &SessionId, turn: &TurnId, what: &str, why: &str) -> String {
    let (what, why) = (what.into(), why.into());
    match call(s, sid, Some(turn), ControllerOp::ForPerson { what, why }) {
        ControllerReply::Ok {
            consultation: Some(id),
            ..
        } => id.0,
        other => panic!("not opened: {other:?}"),
    }
}

/// A text of the person's in Telegram, not received yet.
fn person_says(conv: &str, text: &str, key: &str) -> Incoming {
    Incoming {
        conversation: c(conv),
        author: human(),
        surface: Surface::Telegram,
        kind: InputKind::Text,
        text: text.into(),
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Telegram,
            conversation: conv.into(),
            message: Some(key.into()),
        },
        audience: Audience::Everyone,
        dedup: Some(key.into()),
        envelope: None,
        wake: WakeClass::Evidence,
    }
}

/// One thing that waits for the person is one blocked commission, shown once:
/// nobody is reminded of it, a Stop does not end it, and its daimon closes it.
#[test]
fn what_waits_for_the_person_waits_without_reminders_until_it_is_closed() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "publish it");
    let (turn, _) = s.start(&sid);
    let id = for_person(
        &mut s,
        &sid,
        &turn,
        "pay the domain",
        "the site cannot go up",
    );
    let same = for_person(&mut s, &sid, &turn, "pay the domain", "it expires today");
    assert_eq!(id, same, "the same words are the same item");
    let empty = ControllerOp::ForPerson {
        what: "pay".into(),
        why: " ".into(),
    };
    let refused = ControllerReply::Refused {
        reason: ControllerRefusal::InvalidArguments,
    };
    assert_eq!(call(&mut s, &sid, Some(&turn), empty), refused);
    s.complete(&sid, &turn, "the rest is ready");
    assert_eq!(
        shown(&s, &format!("Blocked: commission {id}, «pay the domain»")),
        1
    );
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.advance(10 * 24 * 3_600_000);
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    s.advance(10 * 24 * 3_600_000);
    assert!(next(&mut s, &sid).is_none(), "nobody is reminded");
    assert_eq!(shown(&s, "Blocked: commission"), 1);
    let waits = s.core.blocked_commissions(&c("c1"));
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert_eq!(
        (waits[0].what.as_str(), waits[0].why.as_str()),
        ("pay the domain", "it expires today")
    );
    // There is no work to check: progress leaves it as it is.
    report(&mut s, &sid, None, &id, ReportState::Progress, "half");
    assert_eq!(stand(&s, &id), (CommissionState::Blocked, true));
    report(&mut s, &sid, None, &id, ReportState::Done, "paid");
    assert_eq!(stand(&s, &id), (CommissionState::Done, false));
    assert!(s.core.blocked_commissions(&c("c1")).is_empty());
}

/// The person takes one off alone, by its number, also under a Stop: no turn
/// runs for it, and the next one that does its work is told, once.
#[test]
fn the_person_takes_one_off_and_the_next_turn_is_told_once() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "publish it");
    let (turn, _) = s.start(&sid);
    let id = for_person(
        &mut s,
        &sid,
        &turn,
        "pay the domain",
        "the site cannot go up",
    );
    let other = for_person(&mut s, &sid, &turn, "choose a name", "the logo waits");
    s.complete(&sid, &turn, "the rest is ready");
    let waits = s.core.blocked_commissions(&c("c1"));
    let number = waits[0].number.clone();
    assert!(
        number.parse::<u64>().is_ok() && id.ends_with(&number),
        "{waits:?}"
    );
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    let t = s.t();
    assert_eq!(s.core.take_off(t, &c("c1"), "99999").unwrap(), None);
    assert_eq!(s.core.take_off(t, &c("c2"), &number).unwrap(), None);
    let off = s.core.take_off(t, &c("c1"), &number).unwrap();
    assert_eq!(off.map(|b| b.what).as_deref(), Some("pay the domain"));
    assert_eq!(s.core.take_off(t, &c("c1"), &number).unwrap(), None, "once");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    s.advance(3_600_000);
    assert!(next(&mut s, &sid).is_none(), "no turn of its own");
    assert_eq!(stand(&s, &id), (CommissionState::Done, false));
    assert_eq!(
        s.core.blocked_commissions(&c("c1"))[0].id.0,
        other,
        "its number stays its own"
    );

    let word = format!("took off their list, as done: commission {id}, «pay the domain»");
    s.say("c1", "go on");
    let (turn, inputs) = s.take_prepare(&sid).unwrap();
    assert!(inputs[0].text.contains(&word), "{inputs:?}");
    // That turn never did its work: the one that does is told.
    let busy = TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Busy,
        reset: None,
    };
    s.outcome(&sid, &turn, busy);
    s.advance(60_000);
    let (turn, input) = next(&mut s, &sid).unwrap();
    assert!(input.text.contains(&word), "{}", input.text);
    s.complete(&sid, &turn, "I go on");
    s.say("c1", "and then?");
    let (_, input) = next(&mut s, &sid).unwrap();
    assert!(!input.text.contains("took off"), "{}", input.text);
}

fn quoted(input: &TurnInput) -> &str {
    match &input.kind {
        InputKind::QuotedReply { quoted } => quoted,
        _ => "",
    }
}

/// The person ends what waits for them in three ways, each once, and the
/// history keeps how. An answer is a message of theirs that says what it
/// answers; what they cancelled is told apart from what is done.
#[test]
fn the_person_answers_cancels_or_does_each_once_and_the_history_keeps_how() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "publish it");
    let (turn, _) = s.start(&sid);
    let mut opened = |what: &str| for_person(&mut s, &sid, &turn, what, "it is needed");
    let (pay, name, logo, key) = (opened("pay"), opened("name"), opened("logo"), opened("key"));
    s.complete(&sid, &turn, "the rest is ready");
    let at = c("c1");
    assert!(s.core.settled_items(&at).is_empty());

    let t = s.t();
    assert!(s.core.take_off(t, &at, &pay).unwrap().is_some());
    let t = s.t();
    assert!(s.core.cancel_item(t, &at, &logo).unwrap().is_some());
    for once in [&pay, &logo] {
        assert_eq!(s.core.cancel_item(t, &at, once).unwrap(), None);
        assert_eq!(s.core.take_off(t, &at, once).unwrap(), None);
    }
    let t = s.t();
    let words = |key: &str| person_says("c1", "call it Nube", key);
    let (given, closed) = s
        .core
        .answer_item(t, &at, &name, words("a"))
        .unwrap()
        .unwrap();
    assert_eq!((given.what.as_str(), closed), ("name", true));
    let again = s.core.answer_item(t, &at, &name, words("b")).unwrap();
    assert_eq!(again, None, "nothing is received twice");
    s.drain();
    let (_, input) = next(&mut s, &sid).unwrap();
    for said in [
        "call it Nube",
        &format!("took off their list, as done: commission {pay}, «pay»"),
        &format!("cancelled, and does not want done: commission {logo}, «logo»"),
    ] {
        assert!(input.text.contains(said), "{said}: {}", input.text);
    }

    let answers = format!("Commission {name}, which waited for me");
    assert!(quoted(&input).starts_with(&answers), "{input:?}");

    report(&mut s, &sid, None, &key, ReportState::Done, "they lent it");
    let kept: Vec<(String, Ended, Option<String>)> = (s.core.settled_items(&at).into_iter())
        .map(|e| (e.id.0, e.how, e.word))
        .collect();
    let expected = [
        (key, Ended::Closed, Some("they lent it".to_string())),
        (name, Ended::Answered, None),
        (logo, Ended::Cancelled, None),
        (pay, Ended::Done, None),
    ];
    assert_eq!(kept, expected);
    assert!(s.core.blocked_commissions(&at).is_empty());
    assert!(s.core.settled_items(&c("c2")).is_empty());
}

/// An answer does not finish the work of others: it stays until its daimon
/// closes it. Cancelled, what was asked of another conversation is withdrawn.
#[test]
fn an_answer_leaves_the_work_of_others_open() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "deploy");
    let (turn, _) = s.start(&sid);
    let id = worker(&mut s, &sid, &turn, "deploy", "/w/deploy");
    report(
        &mut s,
        &sid,
        Some(&turn),
        &id,
        ReportState::Blocked,
        "the key",
    );
    s.complete(&sid, &turn, "it waits");
    let t = s.t();
    let words = person_says("c1", "here it is", "a");
    let (_, closed) = s
        .core
        .answer_item(t, &c("c1"), &id, words)
        .unwrap()
        .unwrap();
    assert!(!closed);
    assert_eq!(stand(&s, &id), (CommissionState::Blocked, true));
    s.drain();
    let (_, input) = next(&mut s, &sid).unwrap();
    assert!(quoted(&input).contains("it stays open"), "{input:?}");
    let t = s.t();
    assert!(s.core.cancel_item(t, &c("c1"), &id).unwrap().is_some());
    assert_eq!(stand(&s, &id), (CommissionState::Declined, false));
}

/// A turn that was cut told it only if its harness had read the message with
/// the note; else the next one says it.
#[test]
fn a_stop_before_the_harness_reads_does_not_lose_what_was_taken_off() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "publish it");
    let (turn, _) = s.start(&sid);
    let id = for_person(&mut s, &sid, &turn, "pay the domain", "it expires");
    s.complete(&sid, &turn, "the rest is ready");
    let t = s.t();
    s.core.take_off(t, &c("c1"), &id).unwrap().expect("by id");
    let cut = |s: &mut Sim, turn: &TurnId| {
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.drain();
        let result = TurnResult::interrupted(InterruptCause::Requested);
        s.outcome(&sid, turn, result);
        let t = s.t();
        s.core.resume(t, &c("c1")).unwrap();
        s.drain();
    };

    s.say("c1", "go on");
    let (turn, inputs) = s.take_prepare(&sid).unwrap();
    assert!(inputs[0].text.contains("took off"), "{inputs:?}");
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    let commit = s.take_request(&sid, |r| matches!(r, Request::Commit { .. }));
    assert!(commit.is_some());
    cut(&mut s, &turn);
    s.say("c1", "and now");
    let (turn, inputs) = s.start(&sid);
    let last = &inputs.last().unwrap().text;
    assert!(last.contains("took off"), "never read, said again: {last}");
    // This one was read before the cut.
    cut(&mut s, &turn);
    s.say("c1", "and then");
    let (_, inputs) = s.start(&sid);
    assert!(
        inputs.iter().all(|i| !i.text.contains("took off")),
        "{inputs:?}"
    );
}

/// An adapter of an older contract would drop the note of a continuation:
/// it is said in the next turn the core prepares.
#[test]
fn an_older_adapter_is_told_in_the_next_prepared_turn() {
    let mut s = Sim::new();
    s.contract.minor = 16;
    let (sid, turn, note) = continued_after_taking_off(&mut s);
    assert_eq!(note, None, "it would be lost there");
    s.complete(&sid, &turn, "a step");
    s.say("c1", "go on");
    let (_, input) = next(&mut s, &sid).unwrap();
    assert!(input.text.contains("took off"), "{}", input.text);
}

/// What waits for the person was asked of nobody: declined closes it, and
/// said again there is nothing to withdraw.
#[test]
fn what_waits_for_the_person_is_closed_not_withdrawn() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "publish it");
    let (turn, _) = s.start(&sid);
    let id = for_person(&mut s, &sid, &turn, "pay the domain", "it expires");
    for (state, words) in [
        (CommissionState::Declined, "is closed (declined)"),
        (CommissionState::Declined, "closed already"),
    ] {
        let reply = report(&mut s, &sid, None, &id, ReportState::Declined, "no need");
        let ControllerReply::Ok {
            note: Some(note), ..
        } = &reply
        else {
            panic!("{reply:?}");
        };
        assert!(note.contains(words), "{note}");
        assert_eq!(stand(&s, &id), (state, false));
    }
}

/// A goal that goes on by itself is told in its next continuation too.
#[test]
fn a_goals_continuation_is_told_what_the_person_took_off() {
    let mut s = Sim::new();
    let (.., note) = continued_after_taking_off(&mut s);
    assert!(note.is_some_and(|n| n.contains("«pay the domain»")));
}

/// The note of a native continuation granted after the person took one off.
fn continued_after_taking_off(s: &mut Sim) -> (SessionId, TurnId, Option<String>) {
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "go");
    let (turn, _) = s.start(&sid);
    let id = for_person(s, &sid, &turn, "pay the domain", "the site cannot go up");
    s.complete(&sid, &turn, "ok");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "ship it".into(), human())
        .unwrap();
    s.drain();
    let first = s.take_core_continuation(&sid);
    if let Some(turn) = first {
        s.complete(&sid, &turn, "a step");
    }
    let t = s.t();
    s.core.take_off(t, &c("c1"), &id).unwrap().expect("by id");
    s.drain();
    let goal_revision = s.obs().goals[0].revision;
    let ask = AdapterEvent::ContinuationRequest {
        request: RequestId::new("r"),
        goal_revision,
    };
    s.event(&sid, ask);
    let given = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }));
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { turn, note, .. },
        ..
    }) = given
    else {
        panic!("{given:?}");
    };
    (sid, turn, note)
}

/// A goal waits for a message only; the end of a worker is one.
#[test]
fn a_workers_end_wakes_a_waiting_goal() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "go");
    s.serve(&sid, "ok");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "ship it".into(), human())
        .unwrap();
    s.drain();
    s.say("c1", "start the build");
    let (turn, _) = s.start(&sid);
    worker(&mut s, &sid, &turn, "build", "/w/build");
    let park = ControllerOp::GoalWait {
        reason: "the build".into(),
        on: WaitCondition::Message,
        deadline_ms: None,
        every_ms: None,
    };
    let reply = call(&mut s, &sid, Some(&turn), park);
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&sid, &turn, "waiting");
    let waiting = |s: &Sim| s.obs().conversations[0].goal_waiting.is_some();
    assert!(waiting(&s));
    look(&mut s, &[("/w/build", "0")]);
    assert!(!waiting(&s), "the goal goes on");
    let (_, input) = next(&mut s, &sid).expect("with the worker's end");
    assert!(input.text.contains("«build»"), "{}", input.text);
}

// ---- one wait ------------------------------------------------------------

/// With no goal the conversation itself waits, by the same record: for all of
/// several conditions, each at its own moment, also across a restart.
#[test]
fn a_conversation_without_a_goal_waits_for_all_its_conditions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "wait for both");
    let (turn, _) = s.start(&sid);
    let wait = |on| ControllerOp::GoalWait {
        reason: "both reviews".into(),
        on,
        deadline_ms: None,
        every_ms: None,
    };
    let nothing = call(&mut s, &sid, Some(&turn), wait(WaitCondition::Message));
    assert_eq!(
        nothing,
        ControllerReply::Refused {
            reason: ControllerRefusal::NoGoal
        },
        "nothing to wait for"
    );
    let both = WaitCondition::All {
        of: vec![file("/w/1"), file("/w/2")],
    };
    let reply = call(&mut s, &sid, Some(&turn), wait(both));
    assert!(
        matches!(
            &reply,
            ControllerReply::Ok {
                consultation: Some(_),
                goal: None,
                note: Some(_),
                ..
            }
        ),
        "{reply:?}"
    );
    s.complete(&sid, &turn, "waiting");
    look(&mut s, &[("/w/1", "0")]);
    assert!(next(&mut s, &sid).is_none(), "one of two");
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now + 40_000);
    s.boot(&sid);
    s.advance(0);
    // The one that held is not looked at again.
    look(&mut s, &[("/w/2", "0")]);
    let (turn, input) = next(&mut s, &sid).expect("both hold");
    assert!(
        input.text.contains("both reviews")
            && input.text.contains("/w/1")
            && input.text.contains("/w/2"),
        "{}",
        input.text
    );
    s.complete(&sid, &turn, "go on");
}

// ---- journey C/D: a commission of another conversation -------------------

fn consult(s: &mut Sim, sid: &SessionId, turn: &TurnId, to: &str, question: &str) -> String {
    let op = ControllerOp::Consult {
        to: c(to),
        question: question.into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Shared,
        project: None,
    };
    match call(s, sid, Some(turn), op) {
        ControllerReply::Ok {
            consultation: Some(id),
            ..
        } => id.0,
        other => panic!("not asked: {other:?}"),
    }
}

/// Asker (`c1`) and executor (`c2`), with one open commission between them.
fn asked() -> (Sim, SessionId, SessionId, String) {
    let (s, asker, executor, id, _) = asked_of(false);
    (s, asker, executor, id)
}

/// The same; an executor that is `busy` has a turn, and the request waits.
fn asked_of(busy: bool) -> (Sim, SessionId, SessionId, String, Option<TurnId>) {
    let mut s = Sim::new();
    let asker = s.conversation("c1", "alpha");
    let executor = s.conversation("c2", "beta");
    let working = busy.then(|| {
        s.say("c2", "work");
        s.start(&executor).0
    });
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    s.say("c1", "get a verdict");
    let (turn, _) = s.start(&asker);
    let id = consult(&mut s, &asker, &turn, "c2", "is it ready?");
    s.complete(&asker, &turn, "asked");
    (s, asker, executor, id, working)
}

/// What a conversation asks on its own rounds says so, and so does what it asks
/// once that comes back, also after a restart of the core. It gives no authority,
/// and what is asked for the person, or beside a message of theirs, never says it.
#[test]
fn what_is_asked_on_a_round_says_so() {
    let mut s = Sim::new();
    let asker = s.conversation("c1", "alpha");
    let executor = s.conversation("c2", "beta");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    let round = Some(Author::Module {
        name: "heartbeat".into(),
    });
    s.module("c1", "look around");
    let (turn, _) = s.start(&asker);
    let id = consult(&mut s, &asker, &turn, "c2", "is it ready?");
    let first = commission(&s, &id);
    assert_eq!(first.set_off_by, round);
    assert_eq!((first.original.clone(), first.another()), (None, None));
    let kept = serde_json::to_value(&first).unwrap();
    assert_eq!(serde_json::from_value::<Consultation>(kept).unwrap(), first);
    s.complete(&asker, &turn, "asked");
    // Whoever was asked, and asks another, does it for the same round.
    let (theirs, _) = next(&mut s, &executor).unwrap();
    let work = worker(&mut s, &executor, &theirs, "tests", "/w/t.done");
    assert_eq!(commission(&s, &work).set_off_by, round);
    s.complete(&executor, &theirs, "It is.");
    let (back, _) = next(&mut s, &asker).expect("it comes back");
    let again = consult(&mut s, &asker, &back, "c2", "and now?");
    assert_eq!(commission(&s, &again).set_off_by, round);
    s.complete(&asker, &back, "asked again");
    // For the person, with a round in the same turn too.
    s.say("c1", "get a verdict");
    let (turn, _) = s.start(&asker);
    let id = consult(&mut s, &asker, &turn, "c2", "is it?");
    assert_eq!(commission(&s, &id).set_off_by, None);
}

/// Whoever a turn is of, if not the person: a conversation that asked, a being
/// of the tribe, on Matrix or told by the messages module, or a round. What the
/// turn starts says it, and so does what comes of that, one step after another
/// and across a restart. A message of the person in the turn makes it theirs.
#[test]
fn what_is_started_for_somebody_else_says_so() {
    use daimon_core::ids::HumanId;
    use daimon_core::model::{Audience, InputKind, PEER_MESSAGES, Surface, TRIBE_MEMBER, anothers};
    let module = |name: &str| Author::Module { name: name.into() };
    let being = |id: &str| Author::Human {
        id: HumanId::new(id),
    };
    let asks = Author::Session {
        id: "100:7".into(),
        name: Some("Seven".into()),
        request: "r1".into(),
        parent: None,
        depth: 0,
        arbiter: false,
        words: None,
    };
    for (author, surface, whose) in [
        (asks.clone(), Surface::Internal, asks),
        (being("ana"), Surface::Matrix, being(TRIBE_MEMBER)),
        (
            module(PEER_MESSAGES),
            Surface::Internal,
            module(PEER_MESSAGES),
        ),
        (module("heartbeat"), Surface::Internal, module("heartbeat")),
        (module("alerts"), Surface::Internal, module("alerts")),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        let other = s.conversation("c2", "beta");
        let t = s.t();
        s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
        let says = |s: &mut Sim, text: &str| {
            if matches!(author, Author::Session { .. }) {
                return s.request_from("c1", text, author.clone());
            }
            let (kind, by) = (InputKind::Text, author.clone());
            s.say_as("c1", text, surface, kind, by, Audience::Everyone)
        };
        let of = Some(whose.clone());
        let asked = says(&mut s, "is it ready?");
        let o = s.original(&asked);
        let direct = anothers(&o.author, o.surface, o.obligation.is_some());
        assert_eq!(direct, of, "what it answers");
        let (turn, _) = next(&mut s, &sid).unwrap();
        let first = worker(&mut s, &sid, &turn, "tests", "/w/t.done");
        assert_eq!(commission(&s, &first).whose(), of, "its worker");
        s.complete(&sid, &turn, "not yet");
        let now = s.now;
        drop(s);
        let mut s = Sim::reopen(&path, config(), caps(), now + 10);
        s.boot(&sid);
        s.boot(&other);
        assert_eq!(commission(&s, &first).whose(), of, "after a restart");
        look(&mut s, &[("/w/t.done", "0")]);
        let (back, _) = next(&mut s, &sid).expect("it comes back");
        let again = consult(&mut s, &sid, &back, "c2", "is it good?");
        assert_eq!(commission(&s, &again).whose(), of, "what it asks then");
        s.complete(&sid, &back, "asked");
        let (theirs, _) = next(&mut s, &other).unwrap();
        let work = worker(&mut s, &other, &theirs, "more", "/w/m.done");
        assert_eq!(commission(&s, &work).whose(), of, "whoever it asked");
        s.complete(&other, &theirs, "It is.");
        let (last, _) = next(&mut s, &sid).expect("it comes back too");
        s.complete(&sid, &last, "ready");
        s.say("c1", "get a verdict");
        let (turn, _) = s.start(&sid);
        let mine = worker(&mut s, &sid, &turn, "verdict", "/w/v.done");
        assert_eq!(commission(&s, &mine).whose(), None, "the person's");
    }
}

/// Of all that a turn has, one that is not known makes it the person's, and
/// somebody who asked is named before a round.
#[test]
fn a_turn_is_somebody_elses_only_if_all_of_it_is() {
    use daimon_core::model::{TRIBE_MEMBER, whose_turn};
    let round = Author::Module {
        name: "heartbeat".into(),
    };
    let being = Author::Human {
        id: daimon_core::ids::HumanId::new(TRIBE_MEMBER),
    };
    let of = |all: &[Option<&Author>]| {
        let all = all.iter().map(|by| Some(((*by)?.clone(), ())));
        whose_turn(all).map(|(by, ())| by)
    };
    let (r, b) = (Some(&round), Some(&being));
    assert_eq!(of(&[]), None);
    assert_eq!(of(&[r]), r.cloned());
    assert_eq!(of(&[r, b, r]), b.cloned());
    for with_the_person in [[None, r], [r, None], [b, None]] {
        assert_eq!(of(&with_the_person), None);
    }
}

/// "Not yet, tests running": the commission stays open, the executor's own
/// worker wakes it, and the verdict arrives with no second question.
#[test]
fn a_verdict_arrives_with_no_second_question() {
    let (mut s, asker, executor, id) = asked();
    let (turn, input) = next(&mut s, &executor).unwrap();
    assert!(
        input.text.contains(&format!("commission {id}")),
        "{}",
        input.text
    );
    let tests = worker(&mut s, &executor, &turn, "tests", "/w/t.done");
    assert_eq!(
        commission(&s, &tests).commission.unwrap().serves.as_deref(),
        Some(id.as_str())
    );
    let reply = report(
        &mut s,
        &executor,
        Some(&turn),
        "",
        ReportState::Progress,
        "tests run",
    );
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&executor, &turn, "Not yet.");
    assert_eq!(stand(&s, &id), (CommissionState::Progress, true));
    let (turn, input) = next(&mut s, &asker).expect("the progress is told");
    assert!(
        input.text.contains("Not yet.") && input.text.contains("[report: progress] tests run"),
        "{}",
        input.text
    );
    assert!(input.text.contains("still open"), "{}", input.text);
    s.complete(&asker, &turn, "Not yet: they test it.");
    // Its check dates pass while the worker runs: nobody is bothered.
    s.advance(CHECK + 1);
    s.advance(CHECK + 1);
    look(&mut s, &[]);
    assert!(next(&mut s, &executor).is_none() && next(&mut s, &asker).is_none());
    s.advance(31_000);
    look(&mut s, &[("/w/t.done", "0")]);
    let (turn, input) = next(&mut s, &executor).expect("its worker's end");
    assert!(
        input
            .text
            .contains(&format!("commission {id}, which is still open")),
        "{}",
        input.text
    );
    let reply = report(
        &mut s,
        &executor,
        Some(&turn),
        &id,
        ReportState::Done,
        "ready: all pass",
    );
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&executor, &turn, "Reported.");
    let (turn, input) = next(&mut s, &asker).expect("the verdict");
    assert!(
        input.text.contains("[report: done] ready: all pass"),
        "{}",
        input.text
    );
    s.complete(&asker, &turn, "It is ready.");
    assert_eq!(stand(&s, &id), (CommissionState::Done, false));
    let requests = s.obs().originals.into_iter();
    let requests = requests.filter(|o| o.conversation == c("c2") && o.obligation.is_some());
    assert_eq!(requests.count(), 1, "asked once");
    s.advance(30 * 24 * 3_600_000);
    assert!(next(&mut s, &executor).is_none() && next(&mut s, &asker).is_none());
}

/// An executor that answers without a report: the answer arrives, the
/// commission stays open, and its check date wakes the executor, whose report
/// then closes it.
#[test]
fn an_executor_that_forgets_is_reminded() {
    let (mut s, asker, executor, id) = asked();
    s.serve(&executor, "I will tell you later.");
    assert_eq!(stand(&s, &id), (CommissionState::Answered, true));
    let (turn, input) = next(&mut s, &asker).unwrap();
    assert!(
        input.text.contains("I will tell you later."),
        "{}",
        input.text
    );
    s.complete(&asker, &turn, "Later, they say.");
    assert!(next(&mut s, &executor).is_none());
    s.advance(CHECK + 1);
    let (turn, input) = next(&mut s, &executor).expect("reminded at the check date");
    assert!(
        input.text.contains("Reminder 1") && input.text.contains("is it ready?"),
        "{}",
        input.text
    );
    let reply = report(&mut s, &executor, Some(&turn), "", ReportState::Done, "");
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&executor, &turn, "Yes, ready.");
    let (turn, input) = next(&mut s, &asker).expect("the verdict");
    assert!(input.text.contains("Yes, ready."), "{}", input.text);
    s.complete(&asker, &turn, "Ready.");
    assert_eq!(stand(&s, &id), (CommissionState::Done, false));
}

/// A request that comes while its executor works on something else, where the
/// harness takes messages into a running turn: it is not put into that turn,
/// whose end would leave it with nobody. It gets the next turn, with nobody's
/// message in between, and one that closes without a report is woken again
/// with the request (reported by another daimon of the old engine, where a
/// request that entered a running turn was forgotten at its end).
#[test]
fn a_request_during_a_turn_is_not_lost_with_that_turn() {
    // Of a conversation of this core.
    let (mut s, _, executor, id, working) = asked_of(true);
    outlives_the_turn(&mut s, &executor, &working.unwrap(), "c2", &id);
    assert!(stand(&s, &id).1, "still open");
    // Of another entry.
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "work");
    let (turn, _) = s.start(&sid);
    let from = Author::Session {
        id: "100:7".into(),
        name: None,
        request: "r1".into(),
        parent: None,
        depth: 0,
        arbiter: false,
        words: None,
    };
    s.request_from("c1", "is it ready?", from);
    outlives_the_turn(&mut s, &sid, &turn, "c1", "r1");
    assert_eq!(s.core.commissions_owed(&c("c1")), ["r1"], "still open");
}

fn outlives_the_turn(s: &mut Sim, sid: &SessionId, turn: &TurnId, conv: &str, id: &str) {
    let steer = |s: &mut Sim| s.take_request(sid, |r| matches!(r, Request::Steer { .. }));
    assert!(steer(s).is_none(), "the request entered the running turn");
    // The harness of this test does take one there.
    s.say(conv, "and the docs?");
    let Some(Request::Steer { input, .. }) = steer(s) else {
        panic!("the person's message was not offered");
    };
    assert!(!input.text.contains("is it ready?"), "{}", input.text);
    s.event(
        sid,
        AdapterEvent::Steered {
            attempt: input.attempt,
            ack: SteerAck::Incorporated,
            unread: false,
        },
    );
    assert!(steer(s).is_none(), "nor behind the person's");
    // The turn ends and says nothing of the request.
    s.complete(sid, turn, "worked");
    let (turn, input) = next(s, sid).expect("the request wakes it by itself");
    assert!(input.text.contains("is it ready?"), "{}", input.text);
    s.complete(sid, &turn, "Other things are done.");
    for n in 1..=2 {
        assert!(next(s, sid).is_none(), "not before its date");
        s.advance((CHECK << (n - 1)) + 1);
        let (turn, input) = next(s, sid).expect("woken with the request");
        assert!(
            input.text.contains(&format!("Reminder {n}"))
                && input.text.contains(id)
                && input.text.contains("is it ready?"),
            "{}",
            input.text
        );
        s.complete(sid, &turn, "Something else.");
    }
}

/// An executor that never reports: a bounded number of reminders, then
/// blocked, told to whoever asked and shown to the human, and nothing more by
/// itself. A later answer still arrives, and whoever asked can close it.
#[test]
fn an_executor_that_never_reports_ends_blocked() {
    let (mut s, asker, executor, id) = asked();
    let mut turns = [0, 0];
    for _ in 0..400 {
        for (n, sid) in [&asker, &executor].into_iter().enumerate() {
            while let Some((turn, _)) = next(&mut s, sid) {
                turns[n] += 1;
                s.complete(sid, &turn, "later");
            }
        }
        s.advance(CHECK / 2);
    }
    assert_eq!(stand(&s, &id), (CommissionState::Blocked, true));
    assert_eq!(turns[1], 4, "the question and three reminders");
    assert_eq!(turns[0], 5, "each answer, and that it is blocked");
    assert_eq!(shown(&s, &format!("Blocked: commission {id}")), 1);
    let reply = report(&mut s, &asker, None, &id, ReportState::Done, "enough");
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    assert!(!stand(&s, &id).1);
    let again = report(&mut s, &executor, None, &id, ReportState::Done, "late");
    let ControllerReply::Ok {
        note: Some(note), ..
    } = again
    else {
        panic!("{again:?}");
    };
    assert!(note.contains("closed already"), "{note}");
}

/// Each state a report gives, and who is told; one a conversation has no part
/// in is refused.
#[test]
fn only_done_and_declined_close() {
    for (state, stands, open) in [
        (ReportState::Progress, CommissionState::Progress, true),
        (ReportState::Blocked, CommissionState::Blocked, true),
        (ReportState::Declined, CommissionState::Declined, false),
        (ReportState::Done, CommissionState::Done, false),
    ] {
        let (mut s, asker, executor, id) = asked();
        s.serve(&executor, "let me see");
        let (turn, _) = next(&mut s, &asker).unwrap();
        s.complete(&asker, &turn, "they look");
        // Outside any turn it is told at once.
        let reply = report(&mut s, &executor, None, &id, state, "because");
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
        assert_eq!(stand(&s, &id), (stands, open), "{state:?}");
        let (turn, input) = next(&mut s, &asker).expect("told");
        assert!(input.text.contains("because"), "{}", input.text);
        s.complete(&asker, &turn, "noted");
        let n = usize::from(state == ReportState::Blocked);
        assert_eq!(shown(&s, "Blocked: commission"), n, "{state:?}");
        let waits = s.core.blocked_commissions(&c("c1"));
        assert_eq!(waits.len(), n, "{waits:?}");
        assert!(waits.iter().all(|w| w.why.contains("because")), "{waits:?}");
        let no = report(&mut s, &executor, None, "c-none", state, "x");
        let refused = ControllerReply::Refused {
            reason: ControllerRefusal::NoCommission,
        };
        assert_eq!(no, refused);
    }
}

/// A declaration means what a report means, and an arbiter answers once.
#[test]
fn a_declaration_and_an_arbiter_close_without_a_report() {
    let (mut s, _, executor, id) = asked();
    let done = format!(
        "Ready.\n<daimon-result>{{\"requests\":[\"{id}\"],\"covered\":[\"{id}\"],\"completed\":[\"{id}\"]}}</daimon-result>"
    );
    s.serve(&executor, &done);
    assert_eq!(stand(&s, &id), (CommissionState::Done, false));

    let mut s = Sim::new();
    let asker = s.conversation("c1", "alpha");
    let arbiter = s.conversation_as("c3", "beta", true);
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c3")]).unwrap();
    s.say("c1", "who is right?");
    let (turn, _) = s.start(&asker);
    let op = ControllerOp::Consult {
        to: c("c3"),
        question: "A or B?".into(),
        scope: ConsultScope::Arbiter,
        visibility: Visibility::Private,
        project: None,
    };
    let reply = call(&mut s, &asker, Some(&turn), op);
    let ControllerReply::Ok {
        consultation: Some(id),
        ..
    } = reply
    else {
        panic!("{reply:?}");
    };
    s.complete(&asker, &turn, "asked");
    s.serve(&arbiter, "A");
    assert_eq!(stand(&s, id.as_str()), (CommissionState::Done, false));
}

/// A request of another entry: the executor's side keeps its own state and is
/// reminded by itself; once whoever asked closes it, no more.
#[test]
fn a_request_of_another_entry_is_reminded_and_released() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let from = Author::Session {
        id: "100:7".into(),
        name: None,
        request: "r1".into(),
        parent: None,
        depth: 0,
        arbiter: false,
        words: None,
    };
    let asked = s.request_from("c1", "is it ready?", from);
    s.serve(&sid, "tests run");
    let state = |s: &Sim| s.original(&asked).commission.map(|m| m.state);
    assert_eq!(state(&s), Some(CommissionState::Answered));
    assert_eq!(s.core.commissions_owed(&c("c1")), ["r1"]);
    s.advance(CHECK + 1);
    let (turn, input) = next(&mut s, &sid).expect("reminded");
    assert!(input.text.contains("Reminder 1"), "{}", input.text);
    s.complete(&sid, &turn, "still running");
    let t = s.t();
    assert!(
        s.core
            .commission_released(t, &c("c1"), "r1", false)
            .unwrap()
    );
    s.drain();
    assert_eq!(state(&s), Some(CommissionState::Done));
    s.advance(30 * 24 * 3_600_000);
    assert!(next(&mut s, &sid).is_none(), "nobody waits for it any more");
}

/// Whoever asked withdraws its request with nobody's help. One that waits
/// never starts; one that runs goes on, and its answer is given to nobody.
/// Said again, nothing is left to withdraw.
#[test]
fn whoever_asked_withdraws_its_request() {
    for started in [false, true] {
        let (mut s, asker, executor, id, working) = asked_of(!started);
        let turn = working.unwrap_or_else(|| s.start(&executor).0);
        let reply = report(&mut s, &asker, None, &id, ReportState::Declined, "no need");
        let ControllerReply::Ok {
            note: Some(note), ..
        } = &reply
        else {
            panic!("{reply:?}");
        };
        assert!(note.contains("is withdrawn"), "{note}");
        assert_eq!(stand(&s, &id), (CommissionState::Declined, false));
        s.complete(&executor, &turn, "it is ready");
        assert!(next(&mut s, &executor).is_none(), "it never starts");
        s.advance(30 * 24 * 3_600_000);
        assert!(
            next(&mut s, &asker).is_none(),
            "nothing is given: {started}"
        );
        assert!(next(&mut s, &executor).is_none(), "nobody is reminded");
        let again = report(&mut s, &asker, None, &id, ReportState::Declined, "");
        let ControllerReply::Ok {
            note: Some(note), ..
        } = &again
        else {
            panic!("{again:?}");
        };
        assert!(note.contains("closed already"), "{note}");
    }
}

/// Closed by its own word while the executor had not started: it can still be
/// withdrawn, so its executor never works for nobody.
#[test]
fn a_request_closed_before_it_started_can_still_be_withdrawn() {
    let (mut s, asker, executor, id, working) = asked_of(true);
    report(&mut s, &asker, None, &id, ReportState::Done, "enough");
    report(&mut s, &asker, None, &id, ReportState::Declined, "");
    assert_eq!(stand(&s, &id), (CommissionState::Declined, false));
    s.complete(&executor, &working.unwrap(), "worked");
    assert!(next(&mut s, &executor).is_none(), "it never starts");
}

/// The executor's side of another entry: a request withdrawn while it waits
/// is not given to the harness; one whose asker only closed it still is.
#[test]
fn a_request_of_another_entry_withdrawn_while_it_waits_never_starts() {
    for withdrawn in [true, false] {
        let mut s = Sim::new();
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "work");
        let (turn, _) = s.start(&sid);
        let from = Author::Session {
            id: "100:7".into(),
            name: None,
            request: "r1".into(),
            parent: None,
            depth: 0,
            arbiter: false,
            words: None,
        };
        let asked = s.request_from("c1", "is it ready?", from);
        assert_eq!(s.core.commissions_owed(&c("c1")), ["r1"]);
        let t = s.t();
        let changed = s
            .core
            .commission_released(t, &c("c1"), "r1", withdrawn)
            .unwrap();
        assert_eq!(changed, withdrawn);
        s.drain();
        s.complete(&sid, &turn, "worked");
        assert_eq!(next(&mut s, &sid).is_none(), withdrawn);
        assert_eq!(s.outcome_of(&asked) == "interrupted", withdrawn);
    }
}

/// A stop ends what the conversation had asked and what it waited for only as
/// long as it lasts: nothing runs meanwhile, and a worker's end is told after
/// the human resumes it.
#[test]
fn a_stopped_conversation_hears_of_its_worker_after_the_resume() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "go");
    let (turn, _) = s.start(&sid);
    worker(&mut s, &sid, &turn, "build", "/w/b");
    s.complete(&sid, &turn, "started");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.advance(10 * CHECK);
    look(&mut s, &[("/w/b", "0")]);
    assert!(next(&mut s, &sid).is_none(), "stopped");
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    s.advance(31_000);
    look(&mut s, &[("/w/b", "0")]);
    let (_, input) = next(&mut s, &sid).expect("its end is not lost");
    assert!(input.text.contains("«build»"), "{}", input.text);
}

fn stop(s: &mut Sim, conversation: &str) {
    let t = s.t();
    s.core.stop(t, &c(conversation), &human()).unwrap();
    s.drain();
}

fn resume(s: &mut Sim, conversation: &str) {
    let t = s.t();
    s.core.resume(t, &c(conversation)).unwrap();
    s.drain();
}

/// Neither a reminder nor a return opens a turn where a person said Stop:
/// each waits, once, for the resume.
#[test]
fn a_commission_opens_no_turn_in_a_stopped_conversation() {
    let (mut s, asker, executor, id) = asked();
    s.serve(&executor, "I will tell you later.");
    let (turn, _) = next(&mut s, &asker).unwrap();
    s.complete(&asker, &turn, "Later, they say.");
    stop(&mut s, "c2");
    for _ in 0..5 {
        s.advance(CHECK + 1);
        assert!(next(&mut s, &executor).is_none(), "a reminder under a Stop");
    }
    resume(&mut s, "c2");
    let (turn, input) = next(&mut s, &executor).expect("the reminder waited");
    assert!(input.text.contains("[core] Reminder"), "{}", input.text);
    stop(&mut s, "c1");
    report(
        &mut s,
        &executor,
        Some(&turn),
        &id,
        ReportState::Done,
        "ready",
    );
    s.complete(&executor, &turn, "Yes, ready.");
    assert!(next(&mut s, &executor).is_none(), "one reminder waited");
    for _ in 0..5 {
        s.advance(CHECK + 1);
        assert!(next(&mut s, &asker).is_none(), "a return under a Stop");
    }
    resume(&mut s, "c1");
    let (_, input) = next(&mut s, &asker).expect("the return waited");
    assert!(input.text.contains("Yes, ready."), "{}", input.text);
}

// ---- the harness's own work ----------------------------------------------

fn listing(wakes: bool) -> Capabilities {
    Capabilities {
        background: Some(BackgroundSupport { wakes }),
        ..caps()
    }
}

fn tasks(s: &mut Sim, sid: &SessionId, left: &[&str], ended: &[TaskEnded]) {
    background(s, sid, json!({ "tasks": left, "ended": ended }));
}

/// The adapter's report as it travels.
fn background(s: &mut Sim, sid: &SessionId, mut report: serde_json::Value) {
    report["event"] = json!("background");
    s.event(sid, serde_json::from_value(report).unwrap());
}

fn failed(task: &str) -> TaskEnded {
    TaskEnded {
        task: task.into(),
        status: Some("failed".into()),
        exit_code: Some(3),
        path: Some("/tmp/out".into()),
        ..TaskEnded::default()
    }
}

/// A task the harness reports is the same commission: one that outlives its
/// turn comes back with its status, code and path. A harness that reopens its
/// own session tells the model first; where it does not, the core tells it.
#[test]
fn a_task_of_the_harness_comes_back_as_a_worker_does() {
    for wakes in [true, false] {
        let mut s = with(listing(wakes));
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "review it");
        let (turn, _) = s.start(&sid);
        tasks(&mut s, &sid, &["short", "review"], &[]);
        // One that ended inside its turn is the turn's own affair.
        tasks(&mut s, &sid, &["review"], &[failed("short")]);
        s.complete(&sid, &turn, "a subagent reviews it");
        let open = s.obs().consultations;
        assert_eq!(open.len(), 1, "{open:?}");
        tasks(&mut s, &sid, &[], &[failed("review")]);
        s.advance(0);
        if wakes {
            assert!(next(&mut s, &sid).is_none(), "the harness tells it first");
            s.advance(config().wait_background_grace_ms + 1);
        }
        let (turn, input) = next(&mut s, &sid).expect("its end wakes its owner");
        for said in ["«review»", "status failed", "exit code 3", "/tmp/out"] {
            assert!(input.text.contains(said), "{said}: {}", input.text);
        }
        s.complete(&sid, &turn, "it failed");
        assert!(
            s.obs()
                .consultations
                .iter()
                .all(|c| c.state != ConsultationState::Open)
        );
    }
}

/// The harness says that it told nobody of an end: the core tells it at once,
/// also where the task had left the list before.
#[test]
fn an_end_the_harness_told_nobody_does_not_wait() {
    for left_before in [false, true] {
        let mut s = with(listing(true));
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "review it");
        let (turn, _) = s.start(&sid);
        tasks(&mut s, &sid, &["build"], &[]);
        s.complete(&sid, &turn, "a subagent builds it");
        if left_before {
            tasks(&mut s, &sid, &[], &[]);
        }
        let end = TaskEnded {
            untold: true,
            ..failed("build")
        };
        tasks(&mut s, &sid, &[], &[end]);
        s.advance(0);
        let (turn, input) = next(&mut s, &sid).expect("told at once");
        assert!(input.text.contains("exit code 3"), "{}", input.text);
        s.complete(&sid, &turn, "seen");
        s.advance(config().wait_background_grace_ms + 1);
        assert!(next(&mut s, &sid).is_none(), "told once");
    }
}

/// The harness told the model of the end itself, by the task's id: the core
/// does not say it again. A text or a turn that says nothing of it is no
/// evidence that the model knows.
#[test]
fn what_the_harness_told_is_not_told_again() {
    for told in [true, false] {
        let mut s = with(listing(true));
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "review it");
        let (turn, _) = s.start(&sid);
        let one = json!({ "tasks": ["review"], "ids": ["t1"] });
        background(&mut s, &sid, one);
        s.complete(&sid, &turn, "a subagent reviews it");
        let end = json!({ "task": "review", "id": "t1", "status": "failed" });
        background(&mut s, &sid, json!({ "tasks": [], "ended": [end] }));
        if told {
            background(&mut s, &sid, json!({ "tasks": [], "told": ["t1"] }));
        }
        s.event(
            &sid,
            AdapterEvent::LateText {
                id: "l1".into(),
                turn: Some(turn),
                text: "Something the session wrote by itself.".into(),
            },
        );
        s.advance(config().wait_background_grace_ms + 1);
        assert_eq!(next(&mut s, &sid).is_none(), told);
        let open = s.obs().consultations;
        assert!(open.iter().all(|c| c.state != ConsultationState::Open));
    }
}

/// The harness's own run that reads the end of a task may take longer than the
/// core waits for it: the core says nothing meanwhile, nor after it completed;
/// where it was cut, or its worker went away, the core tells it, once.
#[test]
fn an_end_being_read_in_a_long_native_run_is_told_once() {
    for goal in [false, true] {
        for ends in ["completed", "cut", "worker gone"] {
            let mut s = with(listing(true));
            let sid = s.conversation("c1", "alpha");
            s.say("c1", "review it");
            let (turn, _) = s.start(&sid);
            let one = json!({ "tasks": ["review"], "ids": ["t1"] });
            background(&mut s, &sid, one);
            s.complete(&sid, &turn, "a subagent reviews it");
            if goal {
                let t = s.t();
                let what = "ship it".to_string();
                s.core.set_goal(t, &c("c1"), what, human()).unwrap();
                s.drain();
                s.advance(1_000);
            }
            assert!(next(&mut s, &sid).is_none(), "it waits for the task");
            let end = json!({ "task": "review", "id": "t1", "status": "failed" });
            background(&mut s, &sid, json!({ "tasks": [], "ended": [end] }));
            background(&mut s, &sid, json!({ "tasks": [], "reading": ["t1"] }));
            for _ in 0..3 {
                s.advance(config().wait_background_grace_ms + 1);
                let given = next(&mut s, &sid);
                assert!(given.is_none(), "{ends}, goal {goal}: {given:?}");
            }
            match ends {
                "completed" => background(&mut s, &sid, json!({ "tasks": [], "told": ["t1"] })),
                "cut" => background(&mut s, &sid, json!({ "tasks": [] })),
                _ => {
                    s.exit(&sid);
                    s.boot(&sid);
                }
            }
            s.advance(1);
            let given = next(&mut s, &sid);
            let about = |g: &Option<(TurnId, TurnInput)>| {
                g.as_ref().is_some_and(|(_, i)| i.text.contains("«review»"))
            };
            assert_eq!(about(&given), ends != "completed", "{ends}: {given:?}");
            if let Some((turn, _)) = given {
                s.complete(&sid, &turn, "seen");
            }
            for _ in 0..3 {
                s.advance(config().wait_background_grace_ms + 1);
                let again = next(&mut s, &sid);
                assert!(!about(&again), "{ends}: {again:?}");
                if let Some((turn, _)) = again {
                    s.complete(&sid, &turn, "on");
                }
            }
        }
    }
}

/// However long the harness's own run reads the end of a task, the core gives
/// it to no second one: past the longest turn the person is told of it, once.
/// The run may still finish, at the limit or after, and nothing is given; where
/// it is cut or its worker goes away, the core gives the end, once.
#[test]
fn an_end_read_for_longer_than_a_turn_may_last_is_marked_and_given_to_nobody_else() {
    let limit = config().wait_background_grace_ms + config().turn_max_ms + 1;
    let stalls = "has not finished in 12 hours";
    for ends in ["at the limit", "after the mark", "cut", "worker gone"] {
        let mut s = with(listing(true));
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "review it");
        let (turn, _) = s.start(&sid);
        let one = json!({ "tasks": ["review"], "ids": ["t1"] });
        background(&mut s, &sid, one);
        s.complete(&sid, &turn, "a subagent reviews it");
        assert!(next(&mut s, &sid).is_none(), "it waits for the task");
        let end = json!({ "task": "review", "id": "t1", "status": "failed" });
        background(&mut s, &sid, json!({ "tasks": [], "ended": [end] }));
        background(&mut s, &sid, json!({ "tasks": [], "reading": ["t1"] }));
        s.advance(limit);
        if ends != "at the limit" {
            for _ in 0..3 {
                let given = next(&mut s, &sid);
                assert!(given.is_none(), "{ends}: {given:?}");
                s.advance(limit);
            }
            assert_eq!(shown(&s, stalls), 1, "{ends}");
            let open = s.obs().consultations;
            let end = open[0].commission.as_ref().and_then(|m| m.ended.as_ref());
            assert!(end.unwrap().stalled.is_some(), "{open:?}");
        }
        match ends {
            "cut" => background(&mut s, &sid, json!({ "tasks": [] })),
            "worker gone" => {
                s.exit(&sid);
                s.boot(&sid);
            }
            _ => background(&mut s, &sid, json!({ "tasks": [], "told": ["t1"] })),
        }
        s.advance(1);
        let given = next(&mut s, &sid);
        let lost = matches!(ends, "cut" | "worker gone");
        assert_eq!(given.is_some(), lost, "{ends}: {given:?}");
        if let Some((turn, input)) = given {
            assert!(input.text.contains("«review»"), "{}", input.text);
            s.complete(&sid, &turn, "seen");
        }
        let open = s.obs().consultations;
        assert!(open.iter().all(|c| c.state != ConsultationState::Open));
        s.advance(limit);
        assert!(next(&mut s, &sid).is_none(), "{ends}: once");
    }
}

/// A task that one person asked for in private is told to nobody else as it
/// stalls, whoever wrote last, and never by its name; with two people here, and
/// one of them in private, nobody is told. It is marked all the same.
#[test]
fn a_stall_tells_nobody_of_private_work() {
    for other in [false, true] {
        let mut s = with(listing(true));
        let sid = s.conversation("c1", "alpha");
        let only = Audience::Human {
            id: HumanId::new("100"),
        };
        let from = Surface::Telegram;
        s.say_as(
            "c1",
            "between us",
            from,
            InputKind::Text,
            human(),
            only.clone(),
        );
        let (turn, _) = s.start(&sid);
        let one = json!({ "tasks": ["the secret plan"], "ids": ["t1"] });
        background(&mut s, &sid, one);
        s.complete(&sid, &turn, "it runs");
        let end = json!({ "task": "the secret plan", "id": "t1", "status": "done" });
        background(&mut s, &sid, json!({ "tasks": [], "ended": [end] }));
        background(&mut s, &sid, json!({ "tasks": [], "reading": ["t1"] }));
        let by = if other {
            Author::Human {
                id: HumanId::new("200"),
            }
        } else {
            human()
        };
        s.say_as(
            "c1",
            "to all",
            from,
            InputKind::Text,
            by,
            Audience::Everyone,
        );
        s.serve(&sid, "answered to all");
        for _ in 0..2 {
            s.advance(config().wait_background_grace_ms + config().turn_max_ms + 1);
        }
        let all = s.obs().deliveries;
        assert!(all.iter().all(|d| !d.text.contains("secret")), "{all:?}");
        let told: Vec<_> = all
            .iter()
            .filter(|d| d.text.contains("has not finished"))
            .collect();
        assert_eq!(told.len(), usize::from(!other), "{told:?}");
        for d in told {
            assert_eq!(d.audience, only);
        }
        let open = s.obs().consultations;
        let end = open[0].commission.as_ref().and_then(|m| m.ended.as_ref());
        assert!(end.unwrap().stalled.is_some(), "{open:?}");
        background(&mut s, &sid, json!({ "tasks": [], "told": ["t1"] }));
        s.advance(1);
        assert!(next(&mut s, &sid).is_none(), "nothing is given twice");
    }
}

/// A task that fails while a turn of the human runs that has nothing to do
/// with it: that turn completes, and the task's result is still delivered.
#[test]
fn an_unrelated_turn_does_not_consume_the_end_of_a_task() {
    let mut s = with(listing(true));
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "review it");
    let (turn, _) = s.start(&sid);
    tasks(&mut s, &sid, &["review"], &[]);
    s.complete(&sid, &turn, "a subagent reviews it");
    s.say("c1", "what time is it?");
    let (turn, _) = s.start(&sid);
    tasks(&mut s, &sid, &[], &[failed("review")]);
    s.complete(&sid, &turn, "ten past three");
    let open = s.obs().consultations;
    assert_eq!(open[0].state, ConsultationState::Open, "{open:?}");
    s.advance(config().wait_background_grace_ms + 1);
    let (turn, input) = next(&mut s, &sid).expect("its end wakes its owner");
    assert!(input.text.contains("exit code 3"), "{}", input.text);
    s.complete(&sid, &turn, "it failed");
    s.advance(config().wait_background_grace_ms + 1);
    assert!(next(&mut s, &sid).is_none(), "once");
}

/// Two tasks described alike are two: each result is delivered once, with
/// the harness's ids and without them.
#[test]
fn two_tasks_described_alike_keep_their_own_results() {
    for ids in [true, false] {
        let mut s = with(listing(false));
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "two reviews");
        let (turn, _) = s.start(&sid);
        let id = |n: &str| if ids { json!(n) } else { json!(null) };
        let of = |all: &[&str]| if ids { json!(all) } else { json!([]) };
        let two = json!({ "tasks": ["review", "review"], "ids": of(&["t1", "t2"]) });
        background(&mut s, &sid, two);
        s.complete(&sid, &turn, "both run");
        let ended =
            |n: &str, status: &str| json!({ "task": "review", "id": id(n), "status": status });
        // The first list leaves one out before the harness says how it ended.
        let one = json!({ "tasks": ["review"], "ids": of(&["t2"]) });
        background(&mut s, &sid, one);
        let first =
            json!({ "tasks": ["review"], "ids": of(&["t2"]), "ended": [ended("t1", "first")] });
        background(&mut s, &sid, first);
        let second = json!({ "tasks": [], "ended": [ended("t2", "second")] });
        background(&mut s, &sid, second);
        let mut texts = Vec::new();
        for _ in 0..4 {
            s.advance(1);
            while s
                .sent
                .iter()
                .any(|(_, r)| matches!(r, Request::Prepare { .. }))
            {
                let (turn, inputs) = s.start(&sid);
                texts.extend(inputs.into_iter().map(|i| i.text));
                s.complete(&sid, &turn, "read");
            }
        }
        let count = |status: &str| {
            let status = format!("status {status}");
            texts.iter().filter(|t| t.contains(&status)).count()
        };
        assert_eq!(
            (count("first"), count("second")),
            (1, 1),
            "ids {ids}: {texts:?}"
        );
    }
}

/// The harness's process went away with its task: its owner is told that too.
#[test]
fn a_task_lost_with_its_process_is_told() {
    let mut s = with(listing(false));
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "review it");
    let (turn, _) = s.start(&sid);
    tasks(&mut s, &sid, &["review"], &[]);
    s.complete(&sid, &turn, "a subagent reviews it");
    s.exit(&sid);
    s.advance(2_000);
    s.boot(&sid);
    s.advance(0);
    let (_, input) = next(&mut s, &sid).expect("told");
    assert!(input.text.contains("is gone"), "{}", input.text);
}

/// The answer to a registration says when the harness cannot report its own
/// tasks.
#[test]
fn a_harness_that_reports_nothing_is_said() {
    for (caps, said) in [(caps(), true), (listing(false), false)] {
        let mut s = with(caps);
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "go");
        let (turn, _) = s.start(&sid);
        let op = ControllerOp::Worker {
            label: "x".into(),
            on: file("/w/x"),
            check_ms: None,
            every_ms: None,
        };
        let ControllerReply::Ok {
            note: Some(note), ..
        } = call(&mut s, &sid, Some(&turn), op)
        else {
            panic!("not registered");
        };
        assert_eq!(note.contains("does not report"), said, "{note}");
    }
}

// ---- the record -------------------------------------------------------------

/// Work that feeds itself is still braked: a worker registered by the turn
/// that takes the end of the one before counts, and its ends reset nothing.
#[test]
fn a_chain_of_workers_is_braked() {
    let config = daimon_core::CoreConfig {
        human_goal_limit: 4,
        automatic_limit: 4,
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "go");
    let (turn, _) = s.start(&sid);
    worker(&mut s, &sid, &turn, "step 0", "/w/0");
    s.complete(&sid, &turn, "started");
    let step = |s: &mut Sim, n: u32| {
        s.advance(31_000);
        look(s, &[(&format!("/w/{}", n - 1), "0")]);
    };
    for n in 1..=4 {
        step(&mut s, n);
        let (turn, _) = next(&mut s, &sid).expect("the next step");
        worker(
            &mut s,
            &sid,
            &turn,
            &format!("step {n}"),
            &format!("/w/{n}"),
        );
        s.complete(&sid, &turn, "next");
        let braked = s.obs().conversations[0].loop_paused.is_some();
        assert_eq!(braked, n == 4, "step {n}: each one counts");
    }
    assert_eq!(shown(&s, "Paused: 4 automatic turns"), 1);
    // The end that comes then is kept, and goes on with the human.
    step(&mut s, 5);
    assert!(next(&mut s, &sid).is_none(), "braked");
    s.say("c1", "go on");
    let (turn, mut read) = s.start(&sid);
    s.complete(&sid, &turn, "going on");
    read.extend(next(&mut s, &sid).map(|(_, input)| input));
    let kept = read.iter().any(|i| i.text.contains("«step 4»"));
    assert!(kept, "nothing was lost: {read:?}");
}

fn goalless(on: WaitCondition, deadline_ms: Option<u64>) -> ControllerOp {
    ControllerOp::GoalWait {
        reason: "the answer".into(),
        on,
        deadline_ms,
        every_ms: None,
    }
}

/// So is a chain of waits: each one opened by the turn that took the end of
/// the one before counts as an automatic turn does.
#[test]
fn a_chain_of_waits_without_a_goal_is_braked() {
    let config = daimon_core::CoreConfig {
        human_goal_limit: 4,
        automatic_limit: 4,
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "go");
    let (mut turn, _) = s.start(&sid);
    let mut waits = 0;
    while waits < 9 {
        let time = WaitCondition::Time { after_ms: 1_000 };
        let reply = call(&mut s, &sid, Some(&turn), goalless(time, None));
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
        s.complete(&sid, &turn, "again");
        s.advance(1_001);
        s.advance(1);
        match next(&mut s, &sid) {
            Some((t, _)) => turn = t,
            None => break,
        }
        waits += 1;
    }
    assert_eq!(waits, 4, "the limit");
    assert!(s.obs().conversations[0].loop_paused.is_some());
}

/// A wait for a message ends with the message: at its deadline nothing says
/// that none came.
#[test]
fn a_message_ends_the_wait_for_one() {
    for comes in [true, false] {
        let mut s = with(caps());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "wait for Ana");
        let (turn, _) = s.start(&sid);
        let op = goalless(WaitCondition::Message, Some(5_000));
        let reply = call(&mut s, &sid, Some(&turn), op);
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
        s.complete(&sid, &turn, "waiting");
        if comes {
            s.say("c1", "here it is");
            let (turn, input) = next(&mut s, &sid).unwrap();
            assert!(input.text.contains("here it is"));
            s.complete(&sid, &turn, "thank you");
        }
        s.advance(5_001);
        s.advance(1);
        assert_eq!(next(&mut s, &sid).is_none(), comes);
        let all = s.obs().consultations;
        assert!(all.iter().all(|c| c.state != ConsultationState::Open));
    }
}

/// The end of a worker is not the message a wait is for: the wait goes on.
#[test]
fn a_workers_end_does_not_end_a_wait_for_a_message() {
    let mut s = with(caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "build, and wait for Ana");
    let (turn, _) = s.start(&sid);
    worker(&mut s, &sid, &turn, "build", "/w/1");
    let op = goalless(WaitCondition::Message, Some(3_600_000));
    let reply = call(&mut s, &sid, Some(&turn), op);
    let ControllerReply::Ok {
        consultation: Some(wait),
        ..
    } = reply
    else {
        panic!("{reply:?}");
    };
    s.complete(&sid, &turn, "waiting");
    look(&mut s, &[("/w/1", "0")]);
    let (turn, _) = next(&mut s, &sid).expect("the build ended");
    s.complete(&sid, &turn, "built");
    assert!(stand(&s, wait.as_str()).1, "still open");
}

/// A commission its owner reports blocked twice is shown once; one that went
/// on in between is shown again.
#[test]
fn a_blocked_commission_is_shown_once() {
    let (mut s, asker, _, id) = asked();
    let blocked = |s: &mut Sim| {
        let reply = report(s, &asker, None, &id, ReportState::Blocked, "no access");
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    };
    blocked(&mut s);
    blocked(&mut s);
    assert_eq!(shown(&s, "Blocked: commission"), 1);
    report(&mut s, &asker, None, &id, ReportState::Progress, "access");
    blocked(&mut s);
    assert_eq!(shown(&s, "Blocked: commission"), 2);
}

/// What was asked of another conversation and is blocked there is listed, and
/// does not say that the topic waits for the person: nothing is asked of them.
#[test]
fn what_is_blocked_between_conversations_does_not_wait_for_the_person() {
    let (mut s, asker, _, id) = asked();
    let waits = |s: &Sim| s.core.topic_status(&c("c1")).unwrap().waiting_for_human;
    report(&mut s, &asker, None, &id, ReportState::Blocked, "a machine");
    let blocked = s.core.blocked_commissions(&c("c1"));
    assert_eq!((blocked.len(), blocked[0].for_person), (1, false));
    assert!(!waits(&s));
    s.say("c1", "go on");
    let (turn, _) = s.start(&asker);
    for_person(&mut s, &asker, &turn, "pay the domain", "it expires");
    let blocked = s.core.blocked_commissions(&c("c1"));
    assert_eq!(blocked.iter().filter(|b| b.for_person).count(), 1);
    assert_eq!(blocked.len(), 2);
    assert!(waits(&s));
}

/// The documents of an earlier release open as they are, and are rewritten as
/// they were: the new fields are absent until they are used.
#[test]
fn earlier_documents_open_unchanged() {
    let (s, ..) = asked();
    let doc = serde_json::to_value(&s.obs().consultations[0]).unwrap();
    assert!(doc.get("commission").is_none(), "{doc}");
    let back: Consultation = serde_json::from_value(doc).unwrap();
    assert_eq!(back.stand(), CommissionState::Asked);
    let _: fn(Store, daimon_core::CoreConfig, Timestamp) -> Result<Core, _> = Core::open;
}

/// `topic_status` reads indexed queue counts, human wait (what was opened for
/// the person), and indexed latest exchange without scanning history.
#[test]
fn topic_status_tracks_indexed_queue_exchange_and_pending() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    let ts0 = s.core.topic_status(&c("c1")).expect("topic exists");
    assert_eq!(
        (
            ts0.execution,
            ts0.queued,
            ts0.waiting_for_human,
            ts0.stopped
        ),
        ("idle", 0, false, false)
    );
    assert!(ts0.last_conversation_at.is_none());

    s.say("c1", "start work");
    let (turn, _) = s.start(&sid);
    let ts_run = s.core.topic_status(&c("c1")).expect("topic exists");
    assert_eq!(ts_run.execution, "working");
    let human_at = ts_run
        .last_conversation_at
        .expect("human original recorded");

    let id = for_person(&mut s, &sid, &turn, "confirm action", "waiting for human");
    assert!(
        s.core
            .topic_status(&c("c1"))
            .expect("topic")
            .waiting_for_human
    );
    s.complete(&sid, &turn, "ready");
    let ts_done = s.core.topic_status(&c("c1")).expect("topic");
    assert_eq!(
        (ts_done.execution, ts_done.waiting_for_human),
        ("idle", true)
    );
    assert!(ts_done.last_conversation_at >= Some(human_at));

    report(&mut s, &sid, None, &id, ReportState::Done, "confirmed");
    assert!(
        !s.core
            .topic_status(&c("c1"))
            .expect("topic")
            .waiting_for_human
    );

    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.say("c1", "queued while stopped");
    let ts_q = s.core.topic_status(&c("c1")).expect("topic");
    assert_eq!(
        (ts_q.stopped, ts_q.queued, ts_q.execution),
        (true, 1, "queued")
    );
}
