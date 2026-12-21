//! Controlled session renewal for every conversation (#1822): the policy
//! marks a renewal due from the adapter's health signals, warns once before,
//! renews only at rest after a handover turn the conversation writes, falls
//! back to the core's seed where that turn fails, and the human's `/renew`,
//! a postponement and the conversation's own controller call take the same
//! path.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, ContinuationDecision, ContinuationRefusal, ControllerOp, ControllerRefusal,
    ControllerReply, HealthReport, Request,
};
use daimon_core::engine::{CONTENT_REFUSALS, RenewalPolicy, RenewalThresholds};
use daimon_core::events::EventKind;
use daimon_core::ids::{OriginalId, RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    Author, FenceReason, HoldScope, InterruptCause, Phase, RefusalReason, ResolveAction,
    SessionState, TurnResult,
};
use daimon_core::{CoreConfig, CoreError, Store};

/// The policy's defaults, but a session renews after one served turn: the
/// journeys here are short.
fn quick() -> CoreConfig {
    CoreConfig {
        renewal: RenewalPolicy {
            default: RenewalThresholds {
                min_turns: 1,
                ..RenewalThresholds::default()
            },
            ..RenewalPolicy::default()
        },
        ..config()
    }
}

fn sim() -> Sim {
    Sim::with(quick(), Store::memory().unwrap(), caps())
}

fn health(s: &mut Sim, sid: &SessionId, report: HealthReport) {
    s.event(sid, AdapterEvent::Health { health: report });
}

/// The harness compacted its context `n` times: one `compacted` each.
fn compactions(s: &mut Sim, sid: &SessionId, n: u32) {
    for _ in 0..n {
        s.event(sid, AdapterEvent::Compacted { turn: None });
    }
}

fn refused_content(s: &mut Sim, sid: &SessionId) {
    health(
        s,
        sid,
        HealthReport {
            refused_content: Some(true),
            ..HealthReport::default()
        },
    );
}

const UNAVAILABLE: TurnResult = TurnResult::RefusedBeforeWork {
    reason: RefusalReason::Unavailable,
    reset: None,
};

/// The pending turn is prepared and committed, never accepted, and refused
/// before any work; `content` says it was for its content.
fn refuse(s: &mut Sim, sid: &SessionId, content: bool) -> (TurnId, Vec<String>) {
    let (turn, inputs) = s.take_prepare(sid).expect("a turn");
    s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(sid, |r| matches!(r, Request::Commit { .. }));
    if content {
        refused_content(s, sid);
    }
    s.outcome(sid, &turn, UNAVAILABLE);
    (turn, inputs.into_iter().map(|i| i.text).collect())
}

fn told(s: &Sim, start: &str) -> Vec<String> {
    s.obs()
        .deliveries
        .into_iter()
        .filter(|d| d.text.starts_with(start))
        .map(|d| d.text)
        .collect()
}

fn session(s: &Sim) -> SessionId {
    s.obs().conversations[0].session.clone().unwrap()
}

fn seed(s: &Sim, sid: &SessionId) -> String {
    s.seeds
        .iter()
        .find(|(at, _)| at == sid)
        .and_then(|(_, seed)| seed.clone())
        .expect("the new session was opened with a seed")
}

fn renewals(s: &Sim) -> Vec<(Author, String, bool)> {
    s.core
        .store()
        .events_after(0, 100_000)
        .unwrap()
        .into_iter()
        .filter_map(|(_, e)| match e.kind {
            EventKind::SessionRenewed {
                by,
                reason,
                handover,
                ..
            } => Some((by, reason, handover)),
            _ => None,
        })
        .collect()
}

/// Runs the handover turn the core sent: its prompt, then this answer.
fn hand_over(s: &mut Sim, sid: &SessionId, text: &str) {
    let (turn, inputs) = s.start(sid);
    assert_eq!(inputs.len(), 1);
    assert!(
        inputs[0].text.starts_with("[Session renewal]"),
        "{}",
        inputs[0].text
    );
    assert!(inputs[0].text.contains("DMK"), "durable lessons go to DMK");
    s.complete(sid, &turn, text);
}

/// Threshold → handover → renew → the next turn continues in the new
/// session, seeded with the handover; the handover itself is delivered to
/// nobody, and the old session receives nothing more.
#[test]
fn a_threshold_renews_at_rest_from_the_handover_the_conversation_wrote() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    compactions(&mut s, &old, 3);
    let o = s.obs();
    let due = o.conversations[0].renewal_due.clone().expect("due");
    assert_eq!(due.by, Author::Core);
    assert!(due.reason.contains("compacted 3 times"), "{}", due.reason);
    hand_over(
        &mut s,
        &old,
        "STATE: the parser is half done; files in /w/c1/src",
    );
    let new = session(&s);
    assert_ne!(new, old);
    assert!(s.ended.contains(&old));
    s.boot(&new);
    let seed = seed(&s, &new);
    assert!(
        seed.starts_with(&format!(
            "Continuity seed: this conversation continues from native session native-{old} (archived read-only)"
        )),
        "{seed}"
    );
    assert!(seed.contains("STATE: the parser is half done; files in /w/c1/src"));
    assert!(told(&s, "STATE").is_empty(), "the handover was delivered");
    let renewed = told(&s, "Session renewed");
    assert_eq!(renewed.len(), 1);
    assert!(
        renewed[0].contains("It starts from a handover the conversation wrote.")
            && renewed[0].contains("compacted 3 times"),
        "{}",
        renewed[0]
    );
    assert_eq!(renewals(&s).len(), 1);
    assert!(renewals(&s)[0].2, "journaled with its handover");
    let o = s.obs();
    assert!(o.conversations[0].renewal_due.is_none());
    assert!(
        o.conversations[0].health.compactions == 0,
        "a fresh session"
    );
    // The work continues in the new session, never in the old one.
    let id = s.say("c1", "go on");
    assert!(s.take_prepare(&old).is_none());
    s.serve(&new, "going on");
    assert_eq!(s.outcome_of(&id), "settled");
}

/// Never during a turn: a renewal that becomes due while one runs waits for
/// its end; nothing is steered into the handover turn, and a message that
/// arrives meanwhile goes to the new session.
#[test]
fn a_renewal_never_runs_during_a_turn() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    s.say("c1", "long work");
    let (turn, _) = s.start(&old);
    compactions(&mut s, &old, 3);
    assert!(s.obs().conversations[0].renewal_due.is_some());
    assert!(
        s.take_prepare(&old).is_none(),
        "nothing starts beside a turn"
    );
    let t = s.t();
    assert!(matches!(
        s.core.renew_session(t, &c("c1"), human(), "x".into(), None),
        Err(CoreError::Busy(_))
    ));
    s.complete(&old, &turn, "done");
    // At rest: the handover turn, and nothing steered into it.
    let (hturn, _) = s.take_prepare(&old).expect("the handover turn");
    s.event(
        &old,
        AdapterEvent::Prepared {
            turn: hturn.clone(),
        },
    );
    let during = s.say("c1", "a message during the handover");
    assert!(
        s.take_request(&old, |r| matches!(r, Request::Steer { .. }))
            .is_none(),
        "steered into the handover"
    );
    assert!(s.take_prepare(&old).is_none());
    s.complete(&old, &hturn, "handover text");
    let new = session(&s);
    s.boot(&new);
    let (_, inputs) = s.start(&new);
    assert!(
        inputs
            .iter()
            .any(|i| i.text == "a message during the handover")
    );
    assert_ne!(s.outcome_of(&during), "settled");
}

/// A provider that refuses the whole thread: two different messages in a
/// row refused before any work for their content (each kept and retried).
/// Renewed at the next rest; the handover turn is refused too, so the core's
/// seed stands in and the human is told why. The refused messages go to the
/// new session. A renewed session the provider refuses again, before it
/// served a turn, is not renewed in a loop, and the human is told.
#[test]
fn a_refused_thread_falls_back_to_the_core_seed_and_does_not_loop() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let one = s.say("c1", "refused message");
    refuse(&mut s, &old, true);
    assert!(
        s.obs().conversations[0].renewal_due.is_none(),
        "one refusal is this message's"
    );
    // Its retry is refused again: the same message proves nothing more.
    s.advance(600);
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["refused message"]);
    assert!(s.obs().conversations[0].renewal_due.is_none(), "a retry");
    let two = s.say("c1", "another message");
    let (_, texts) = refuse(&mut s, &old, true);
    assert!(texts.iter().any(|t| t == "another message"), "{texts:?}");
    let due = s.obs().conversations[0].renewal_due.clone();
    assert!(due.is_some_and(|r| r.refusal), "two different messages");
    let (hturn, _) = s.take_prepare(&old).expect("the handover turn");
    s.event(
        &old,
        AdapterEvent::Prepared {
            turn: hturn.clone(),
        },
    );
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    s.outcome(&old, &hturn, UNAVAILABLE);
    let new = session(&s);
    assert_ne!(new, old);
    s.boot(&new);
    let seed = seed(&s, &new);
    assert!(
        seed.contains("No handover could be written (the handover turn was refused"),
        "{seed}"
    );
    // The core's record of the conversation is in the seed, without what
    // waits to be sent (it comes as messages).
    assert!(
        seed.contains("[Gateway record of this conversation]"),
        "{seed}"
    );
    assert!(seed.contains("human:100 wrote: first"), "{seed}");
    assert!(!seed.contains("refused message"), "{seed}");
    let renewed = told(&s, "Session renewed");
    assert!(
        renewed[0].contains("No handover could be written")
            && renewed[0].contains("refuses this native thread"),
        "{}",
        renewed[0]
    );
    assert!(
        !renewed[0].contains("flagged"),
        "no provider words: {}",
        renewed[0]
    );
    assert!(!renewals(&s)[0].2);
    // The refused messages are sent again, to the new session, at once.
    let (turn, inputs) = s.take_prepare(&new).expect("sent again");
    assert!(inputs.iter().any(|i| i.original == one));
    assert!(inputs.iter().any(|i| i.original == two));
    s.event(&new, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&new, |r| matches!(r, Request::Commit { .. }));
    // Refused there too, before it served anything: shown, not renewed.
    health(
        &mut s,
        &new,
        HealthReport {
            thread_refused: Some("the provider says so".into()),
            ..HealthReport::default()
        },
    );
    s.outcome(&new, &turn, UNAVAILABLE);
    assert!(s.obs().conversations[0].renewal_due.is_none());
    assert_eq!(session(&s), new);
    assert_eq!(renewals(&s).len(), 1);
    assert!(s.obs().conversations[0].renewal_stalled.is_some());
    assert_eq!(told(&s, "Automatic session renewal stopped").len(), 1);
}

/// Only refusals in a row count: one of anything else between them (a busy
/// harness, here) ends the streak; and a refusal word for no running turn
/// counts for nothing (#1822 review).
#[test]
fn content_refusals_count_only_in_a_row_and_for_the_running_turn() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    s.say("c1", "one");
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["one"]);
    s.say("c1", "two");
    let (turn, inputs) = s.take_prepare(&old).expect("a turn");
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0].text, "two");
    s.event(&old, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    s.outcome(
        &old,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        },
    );
    // A late word with no turn running.
    refused_content(&mut s, &old);
    s.say("c1", "three");
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["three"]);
    assert!(
        s.obs().conversations[0].renewal_due.is_none(),
        "flagged, busy, flagged is no streak"
    );
    assert_eq!(s.obs().conversations[0].health.content_streak, 1);
    // A turn the adapter did not call a content refusal is no part of one.
    s.say("c1", "four");
    let (_, texts) = refuse(&mut s, &old, false);
    assert_eq!(texts, ["four"]);
    assert!(s.obs().conversations[0].renewal_due.is_none());
    assert_eq!(s.obs().conversations[0].health.content_streak, 0);
}

/// A message refused for its content again and again is kept for the human
/// after `CONTENT_REFUSALS` refusals, not retried for ever.
#[test]
fn a_message_refused_for_its_content_is_kept_after_its_retries() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let id = s.say("c1", "the same words");
    for n in 0..CONTENT_REFUSALS {
        s.advance(60_000);
        let (_, texts) = refuse(&mut s, &old, true);
        assert_eq!(texts, ["the same words"], "refusal {n}");
    }
    let kept = told(&s, "Not started: the provider refused your message");
    assert_eq!(kept.len(), 1, "{kept:?}");
    s.advance(24 * 60 * 60 * 1000);
    assert!(s.take_prepare(&old).is_none(), "retried after its retries");
    assert_eq!(s.outcome_of(&id), "unanswered");
    assert!(s.original(&id).held);
    assert!(s.obs().conversations[0].renewal_due.is_none());
}

/// The advance warning: once per approach, to the human at once and to the
/// conversation inside its next turn; then the renewal at the first rest
/// after the threshold.
#[test]
fn a_renewal_is_warned_once_before_it_comes() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    compactions(&mut s, &old, 2);
    let warned = told(&s, "Session renewal coming");
    assert_eq!(warned.len(), 1);
    assert!(
        warned[0].contains("after its next compaction") && warned[0].contains("/renew later"),
        "{}",
        warned[0]
    );
    assert!(s.obs().conversations[0].renewal_due.is_none());
    // The conversation reads it in its next turn, once.
    s.say("c1", "next");
    let (turn, inputs) = s.start(&old);
    let last = &inputs.last().unwrap().text;
    assert!(
        last.starts_with("next\n\n[Gateway notice: a renewal of this native session is coming"),
        "{last}"
    );
    s.complete(&old, &turn, "noted");
    health(
        &mut s,
        &old,
        HealthReport {
            context_tokens: Some(10),
            ..HealthReport::default()
        },
    );
    s.say("c1", "again");
    let (turn, inputs) = s.start(&old);
    assert!(!inputs.last().unwrap().text.contains("Gateway notice"));
    s.complete(&old, &turn, "ok");
    assert_eq!(told(&s, "Session renewal coming").len(), 1, "warned twice");
    compactions(&mut s, &old, 1);
    hand_over(&mut s, &old, "handover");
    assert_ne!(session(&s), old);
}

/// A coming automatic renewal can be postponed once: it waits that many
/// turns, a second postponement is refused, and then it runs.
#[test]
fn a_renewal_can_be_postponed_once() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let t = s.t();
    assert!(
        s.core.postpone_renewal(t, &c("c1"), human()).is_err(),
        "nothing to postpone"
    );
    compactions(&mut s, &old, 2);
    let t = s.t();
    s.core.postpone_renewal(t, &c("c1"), human()).unwrap();
    s.drain();
    assert_eq!(told(&s, "Session renewal postponed").len(), 1);
    compactions(&mut s, &old, 1);
    assert!(s.obs().conversations[0].renewal_due.is_none(), "postponed");
    let t = s.t();
    assert!(s.core.postpone_renewal(t, &c("c1"), human()).is_err());
    // The conversation itself cannot postpone it again either.
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s
        .core
        .controller(t, &token, ControllerOp::Renew { later: true })
        .unwrap();
    assert_eq!(
        reply,
        ControllerReply::Refused {
            reason: ControllerRefusal::NotPostponable
        }
    );
    for n in 0..3 {
        assert!(s.obs().conversations[0].renewal_due.is_none(), "turn {n}");
        s.say("c1", &format!("turn {n}"));
        s.serve(&old, "ok");
    }
    // Postponed turns are over: due, and run at this rest.
    assert!(s.obs().conversations[0].renewal_due.is_some());
    hand_over(&mut s, &old, "handover");
    assert_ne!(session(&s), old);
}

/// The human's `/renew` takes the same path: asked during a turn, it waits
/// for its end, runs the handover and renews, attributed to the human.
#[test]
fn the_human_renews_through_the_same_handover() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "work");
    let (turn, _) = s.start(&old);
    let t = s.t();
    s.core.request_renewal(t, &c("c1"), human(), "").unwrap();
    s.drain();
    assert_eq!(
        told(
            &s,
            "Session renewal requested: it happens once the current turn ends"
        )
        .len(),
        1
    );
    assert!(s.take_prepare(&old).is_none());
    s.complete(&old, &turn, "done");
    hand_over(&mut s, &old, "my handover");
    let new = session(&s);
    assert_ne!(new, old);
    s.boot(&new);
    assert!(seed(&s, &new).contains("my handover"));
    assert_eq!(renewals(&s), [(human(), "asked for".to_string(), true)]);
}

/// The conversation can ask for its own renewal through the controller.
#[test]
fn the_conversation_can_renew_itself() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "work");
    s.serve(&old, "done");
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s
        .core
        .controller(t, &token, ControllerOp::Renew { later: false })
        .unwrap();
    assert!(matches!(reply, ControllerReply::Ok { .. }));
    s.drain();
    hand_over(&mut s, &old, "handover");
    assert_ne!(session(&s), old);
    assert_eq!(renewals(&s)[0].0, Author::Conversation { id: c("c1") });
}

/// A handover turn that takes too long is stopped; the core's seed stands in.
#[test]
fn a_slow_handover_turn_is_stopped_and_the_core_seed_stands_in() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "work");
    s.serve(&old, "done");
    compactions(&mut s, &old, 3);
    let (turn, _) = s.start(&old);
    s.advance(16 * 60 * 1000);
    assert!(
        s.take_request(&old, |r| matches!(r, Request::Interrupt { .. }))
            .is_some(),
        "the overdue handover was not stopped"
    );
    s.outcome(
        &old,
        &turn,
        TurnResult::interrupted(daimon_core::model::InterruptCause::Requested),
    );
    let new = session(&s);
    assert_ne!(new, old);
    s.boot(&new);
    assert!(seed(&s, &new).contains("the handover turn took too long"));
}

/// A stop during the handover turn: it is not taken for a failure; the
/// handover runs again once the conversation is resumed.
#[test]
fn a_stop_during_the_handover_runs_it_again_after_resume() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "work");
    s.serve(&old, "done");
    compactions(&mut s, &old, 3);
    let (turn, _) = s.start(&old);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.outcome(
        &old,
        &turn,
        TurnResult::interrupted(daimon_core::model::InterruptCause::Requested),
    );
    assert_eq!(session(&s), old, "renewed while stopped");
    assert!(s.take_prepare(&old).is_none());
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    hand_over(&mut s, &old, "handover after the stop");
    let new = session(&s);
    s.boot(&new);
    assert!(seed(&s, &new).contains("handover after the stop"));
}

/// The warning stays until a turn that carries it reaches the harness: a
/// turn stopped between Prepare and Prepared, and withdrawn, gives it to the
/// next one (#1822 review).
#[test]
fn a_warning_of_a_withdrawn_turn_goes_with_the_next_one() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    compactions(&mut s, &old, 2);
    s.say("c1", "next");
    let (turn, inputs) = s.take_prepare(&old).expect("a turn");
    assert!(inputs[0].text.contains("[Gateway notice: a renewal"));
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.event(&old, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&old, |r| matches!(r, Request::Commit { .. }))
            .is_none()
    );
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let (turn, inputs) = s.start(&old);
    let last = &inputs.last().unwrap().text;
    assert!(last.contains("[Gateway notice: a renewal"), "{last}");
    s.complete(&old, &turn, "noted");
    s.say("c1", "again");
    let (_, inputs) = s.start(&old);
    assert!(!inputs.last().unwrap().text.contains("Gateway notice"));
}

/// After a postponement nothing advises postponing again: neither what the
/// conversation reads next nor a later warning to the human.
#[test]
fn a_postponement_leaves_no_advice_to_postpone_again() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    compactions(&mut s, &old, 2);
    let t = s.t();
    s.core.postpone_renewal(t, &c("c1"), human()).unwrap();
    s.drain();
    s.say("c1", "next");
    let (_, inputs) = s.start(&old);
    let last = &inputs.last().unwrap().text;
    assert!(last.contains("was postponed by 3 turns"), "{last}");
    assert!(!last.contains("`later: true`"), "{last}");
    let postponed = told(&s, "Session renewal postponed");
    assert!(
        postponed[0].contains("cannot be postponed again"),
        "{postponed:?}"
    );
}

/// A Stop and a completed handover that races it: nothing changes before
/// the Resume, the written handover is kept, and the renewal follows it
/// (#1822 review, probe 5).
#[test]
fn a_handover_that_completes_after_a_stop_waits_for_the_resume() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "work");
    s.serve(&old, "done");
    compactions(&mut s, &old, 3);
    let (turn, _) = s.start(&old);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    // The harness finished before it heard the interrupt.
    s.complete(&old, &turn, "the handover, written anyway");
    s.advance(5_000);
    let revision = s.obs().conversations[0].revision;
    assert_eq!(session(&s), old, "renewed while stopped");
    assert!(s.take_prepare(&old).is_none());
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let new = session(&s);
    assert_ne!(new, old);
    assert_eq!(s.obs().conversations[0].revision, revision + 1);
    s.boot(&new);
    assert!(seed(&s, &new).contains("the handover, written anyway"));
}

/// A session hold that does not interrupt, placed while the handover turn
/// runs, with a human message queued: the handover finishes, but nothing
/// switches and nothing is prepared while the hold stands; on release the
/// renewal happens and the new session takes the message (probe 4).
#[test]
fn a_hold_keeps_the_session_until_it_is_released() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "work");
    s.serve(&old, "done");
    compactions(&mut s, &old, 3);
    let (turn, _) = s.start(&old);
    let t = s.t();
    let hold = s
        .core
        .place_hold(
            t,
            &HoldScope::Session { id: old.clone() },
            "test".into(),
            "maintenance".into(),
            600_000,
            false,
        )
        .unwrap();
    s.drain();
    let id = s.say("c1", "a message under the hold");
    let waits = told(&s, "Your message waits for the session renewal");
    assert!(waits.is_empty() || waits.len() == 1, "{waits:?}");
    s.complete(&old, &turn, "handover under the hold");
    s.advance(5_000);
    assert_eq!(session(&s), old, "renewed under a hold");
    assert!(s.take_prepare(&old).is_none());
    let t = s.t();
    s.core.release_hold(t, &hold).unwrap();
    s.drain();
    let new = session(&s);
    assert_ne!(new, old);
    s.boot(&new);
    let (_, inputs) = s.start(&new);
    assert!(inputs.iter().any(|i| i.original == id));
}

/// A human message that is queued when the handover turn starts is told
/// why it waits.
#[test]
fn a_queued_message_is_told_it_waits_for_the_handover() {
    // A harness that takes no steer: the message waits for the next turn.
    let no_steer = daimon_core::contract::Capabilities {
        steer: false,
        ..caps()
    };
    let mut s = Sim::with(quick(), Store::memory().unwrap(), no_steer);
    let old = s.conversation("c1", "alpha");
    s.say("c1", "work");
    let (turn, _) = s.start(&old);
    compactions(&mut s, &old, 3);
    let id = s.say("c1", "queued during the turn");
    assert!(told(&s, "Your message waits").is_empty());
    s.complete(&old, &turn, "done");
    let waits = told(&s, "Your message waits for the session renewal");
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert!(waits[0].contains("at most 15 minutes"), "{}", waits[0]);
    hand_over(&mut s, &old, "handover");
    let new = session(&s);
    s.boot(&new);
    let (_, inputs) = s.start(&new);
    assert!(inputs.iter().any(|i| i.original == id));
}

/// Rewrites the stored documents of one kind.
fn rewrite(path: &std::path::Path, kind: &str, change: impl Fn(&mut serde_json::Value)) {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut read = db
        .prepare("SELECT id, body FROM docs WHERE kind = ?1")
        .unwrap();
    let rows: Vec<(String, String)> = read
        .query_map([kind], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(read);
    assert!(!rows.is_empty(), "no {kind}");
    for (id, body) in rows {
        let mut v: serde_json::Value = serde_json::from_str(&body).unwrap();
        change(&mut v);
        db.execute(
            "UPDATE docs SET body = ?1 WHERE kind = ?2 AND id = ?3",
            [v.to_string(), kind.to_string(), id],
        )
        .unwrap();
    }
}

/// A session that does not serve (fenced) is renewed from the core's seed,
/// but not while the conversation is stopped.
#[test]
fn a_fenced_session_is_renewed_only_once_no_stop_holds_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(quick(), Store::open(&path).unwrap(), caps());
    let old = s.conversation("c1", "alpha");
    let lost = s.say("c1", "work");
    s.serve(&old, "done");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let t = s.t();
    s.core
        .request_renewal(t, &c("c1"), human(), "stuck")
        .unwrap();
    s.drain();
    let now = s.now + 10;
    drop(s);
    rewrite(&path, "session", |v| {
        v["state"] = serde_json::to_value(SessionState::Fenced {
            reason: FenceReason::Uncertain {
                original: lost.clone(),
            },
        })
        .unwrap();
    });
    let mut s = Sim::reopen(&path, quick(), caps(), now);
    s.advance(5_000);
    assert_eq!(session(&s), old, "renewed while stopped");
    assert!(s.obs().conversations[0].renewal_due.is_some());
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let new = session(&s);
    assert_ne!(new, old);
    s.boot(&new);
    assert!(
        seed(&s, &new).contains("No handover could be written (the native session does not serve)"),
        "{}",
        seed(&s, &new)
    );
}

/// The limit on automatic renewals in a row: past `max_automatic` within
/// the window the policy stops, says so once, and the human can still renew.
#[test]
fn automatic_renewals_in_a_row_stop_at_the_limit() {
    let mut s = sim();
    let mut sid = s.conversation("c1", "alpha");
    for n in 0..3 {
        s.say("c1", &format!("work {n}"));
        s.serve(&sid, "done");
        compactions(&mut s, &sid, 3);
        hand_over(&mut s, &sid, "handover");
        let new = session(&s);
        assert_ne!(new, sid, "renewal {n}");
        sid = new;
        s.boot(&sid);
    }
    s.say("c1", "work 3");
    s.serve(&sid, "done");
    compactions(&mut s, &sid, 3);
    assert!(s.obs().conversations[0].renewal_due.is_none());
    let stalled = s.obs().conversations[0].renewal_stalled.clone();
    assert!(
        stalled.as_deref() == Some("3 automatic renewals within 24 hours"),
        "{stalled:?}"
    );
    let told_ = told(&s, "Automatic session renewal stopped");
    assert_eq!(told_.len(), 1);
    assert!(told_[0].contains("/renew"), "{}", told_[0]);
    compactions(&mut s, &sid, 1);
    assert_eq!(
        told(&s, "Automatic session renewal stopped").len(),
        1,
        "once"
    );
    let t = s.t();
    s.core.request_renewal(t, &c("c1"), human(), "").unwrap();
    s.drain();
    hand_over(&mut s, &sid, "handover");
    assert_ne!(session(&s), sid);
    assert!(s.obs().conversations[0].renewal_stalled.is_none());
    // A day later the policy renews again.
    let sid = session(&s);
    s.boot(&sid);
    s.advance(24 * 60 * 60 * 1000);
    s.say("c1", "next day");
    s.serve(&sid, "done");
    compactions(&mut s, &sid, 3);
    assert!(s.obs().conversations[0].renewal_due.is_some());
}

/// The default policy renews a session only after it served three turns.
#[test]
fn by_default_a_session_serves_three_turns_before_a_renewal() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "one");
    s.serve(&sid, "done");
    compactions(&mut s, &sid, 3);
    assert!(s.obs().conversations[0].renewal_due.is_none());
    for n in 0..2 {
        s.say("c1", &format!("more {n}"));
        s.serve(&sid, "done");
    }
    assert!(s.obs().conversations[0].renewal_due.is_some());
}

/// Served turns are derived again from the stored turns at every open: a
/// store whose sessions carry no count (an earlier release, or a rollback in
/// between) counts them.
#[test]
fn served_turns_are_derived_from_the_stored_turns_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    for n in 0..3 {
        s.say("c1", &format!("turn {n}"));
        s.serve(&sid, "done");
    }
    assert_eq!(s.obs().conversations[0].health.turns, 3);
    let now = s.now + 10;
    drop(s);
    // As the previous release stores a session: no health at all.
    rewrite(&path, "session", |v| {
        v.as_object_mut().map(|o| o.remove("health"));
    });
    let s = Sim::reopen(&path, config(), caps(), now);
    assert_eq!(s.obs().conversations[0].health.turns, 3);
}

fn goal_config() -> CoreConfig {
    CoreConfig {
        automatic_limit: 3,
        human_goal_limit: 3,
        ..quick()
    }
}

/// The goal fixture of `goal_resume.rs`: a goal a human set after one
/// answered message, on a stored core, restarted; the core's resume turn is
/// committed and three compactions make a renewal due during it.
fn goal_resume_due(path: &std::path::Path) -> (Sim, SessionId, TurnId) {
    let mut s = Sim::with(goal_config(), Store::open(path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(path, goal_config(), caps(), now);
    s.boot(&sid);
    let (turn, _) = s.take_prepare(&sid).expect("the core resumes the goal");
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_some()
    );
    compactions(&mut s, &sid, 3);
    assert!(s.obs().conversations[0].renewal_due.is_some());
    (s, sid, turn)
}

/// Completes the handover and boots the new session.
fn renew_after(s: &mut Sim, old: &SessionId) -> SessionId {
    hand_over(s, old, "handover");
    let new = session(s);
    assert_ne!(&new, old);
    s.boot(&new);
    new
}

/// Probe 1: a goal step that ended uncertain waits for a human, across the
/// renewal too.
#[test]
fn an_uncertain_goal_step_still_waits_after_a_renewal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid, turn) = goal_resume_due(&path);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    s.exit(&sid);
    s.boot(&sid);
    let new = renew_after(&mut s, &sid);
    s.advance(5_000);
    assert!(s.take_prepare(&new).is_none(), "a goal step was resumed");
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, goal_config(), caps(), now);
    s.boot(&new);
    s.advance(5_000);
    assert!(s.take_prepare(&new).is_none(), "resumed after a restart");
}

/// Probe 2: a goal step cut by the quota after work is kept for
/// reconciliation, across the renewal too.
#[test]
fn a_goal_step_under_reconciliation_is_not_repeated_after_a_renewal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid, turn) = goal_resume_due(&path);
    s.outcome(
        &sid,
        &turn,
        TurnResult::Interrupted {
            cause: InterruptCause::QuotaAfterWork { observed_spend: 5 },
            parts: Vec::new(),
        },
    );
    let new = renew_after(&mut s, &sid);
    s.advance(5_000);
    assert!(s.take_prepare(&new).is_none(), "a goal step was repeated");
}

/// Probe 3: a goal step refused for a quota with a reset is tried again at
/// the reset, not at the renewal.
#[test]
fn a_quota_reset_of_a_goal_holds_across_a_renewal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid, turn) = goal_resume_due(&path);
    let reset = s.now + 3_600_000;
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Quota,
            reset: Some(Timestamp(reset)),
        },
    );
    let new = renew_after(&mut s, &sid);
    s.advance(60_000);
    assert!(s.take_prepare(&new).is_none(), "resumed before the reset");
    let wait = reset.saturating_sub(s.now) + 1;
    s.advance(wait);
    assert!(s.take_prepare(&new).is_some(), "tried again at the reset");
}

/// A goal that was running is resumed in the new session at once.
#[test]
fn a_running_goal_is_resumed_after_a_renewal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid, turn) = goal_resume_due(&path);
    s.complete(&sid, &turn, "a step");
    let new = renew_after(&mut s, &sid);
    let (_, inputs) = s.take_prepare(&new).expect("the goal goes on");
    assert!(inputs[0].text.starts_with("Continue working on the goal"));
}

// ---- review r2 of #1838: a message held after its refusals ----------------

/// The message an original's notices reply to: the simulator's `say`
/// replies to message `m<n>` of its update `u<n>`.
fn reply_to(s: &Sim, id: &OriginalId) -> Option<String> {
    s.original(id)
        .dedup
        .and_then(|d| d.strip_prefix('u').map(|n| format!("m{n}")))
}

/// Whether an original is held for its human.
fn held(s: &Sim, id: &OriginalId) -> bool {
    let o = s.original(id);
    o.held && o.outcome == "unanswered"
}

/// The phase's retry time of an original.
fn retry_at(s: &Sim, id: &OriginalId) -> Option<Timestamp> {
    match s.original(id).phase {
        Phase::RetainedUnsent { retry_at, .. } => Some(retry_at),
        _ => None,
    }
}

/// A's three content refusals and its held state, in the session `sid`.
fn hold_a(s: &mut Sim, sid: &SessionId) -> OriginalId {
    let a = s.say("c1", "the same words");
    for n in 0..CONTENT_REFUSALS {
        s.advance(60_000);
        let (_, texts) = refuse(s, sid, true);
        assert_eq!(texts, ["the same words"], "refusal {n}");
    }
    assert!(held(s, &a), "held");
    a
}

/// Review r2 of #1838, case 2a: three refusals of A interleaved with
/// successes of B and C before A's retries. Each refusal of A still counts
/// (it is held at the third), while the thread's streak starts again at
/// every success.
#[test]
fn a_messages_refusals_are_not_reset_by_other_messages_successes() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let a = s.say("c1", "A words");
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["A words"]);
    s.say("c1", "B words");
    let (turn, inputs) = s.start(&old);
    assert_eq!(inputs[0].text, "B words", "B before A's retry");
    s.complete(&old, &turn, "B answered");
    assert_eq!(s.obs().conversations[0].health.content_streak, 0);
    s.advance(60_000);
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["A words"], "A's retry");
    s.say("c1", "C words");
    let (turn, inputs) = s.start(&old);
    assert_eq!(inputs[0].text, "C words", "C before A's retry");
    s.complete(&old, &turn, "C answered");
    assert!(told(&s, "Not started: the provider refused your message").is_empty());
    s.advance(60_000);
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["A words"], "A's second retry");
    // Its third refusal: held, the human told once.
    assert!(held(&s, &a));
    let kept = told(&s, "Not started: the provider refused your message 3 times");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].contains("/renew") && kept[0].contains("/dismiss"));
    // One message refused, three times, between successes: no thread.
    assert_eq!(s.obs().conversations[0].health.content_streak, 1);
    assert!(s.obs().conversations[0].renewal_due.is_none());
    s.advance(24 * 60 * 60 * 1000);
    assert!(
        s.take_prepare(&old).is_none(),
        "A retried after it was held"
    );
}

/// Review r2 of #1838, case 2b: after A is held, a distinct B and C refused
/// for their content in the same served session make the thread's renewal
/// due. The automatic renewal sends B and C again in the new session, but
/// not A (held, as the human was told) nor E (a busy refusal, whose retry
/// keeps its time).
#[test]
fn an_automatic_renewal_leaves_a_held_message_held() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let a = hold_a(&mut s, &old);
    let e = s.say("c1", "E words");
    let (turn, _) = s.take_prepare(&old).expect("E");
    s.event(&old, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    s.outcome(
        &old,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        },
    );
    let e_retry = retry_at(&s, &e).expect("E waits for its retry");
    s.say("c1", "B words");
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["B words"]);
    s.say("c1", "C words");
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["C words"]);
    assert!(s.obs().conversations[0].renewal_due.is_some(), "the thread");
    hand_over(&mut s, &old, "handover");
    let new = session(&s);
    assert_ne!(new, old);
    assert!(held(&s, &a), "A was released");
    assert_eq!(retry_at(&s, &e), Some(e_retry), "E's retry moved");
    s.boot(&new);
    let (turn, inputs) = s.take_prepare(&new).expect("B and C again");
    let texts: Vec<_> = inputs.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, ["B words", "C words"]);
    s.event(&new, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&new, |r| matches!(r, Request::Commit { .. }));
    s.complete(&new, &turn, "answered");
    assert!(held(&s, &a));
    assert!(
        !told(&s, "Session renewed")[0].contains("held"),
        "an automatic renewal sends no held message"
    );
}

/// The human's own `/renew` sends a held message again, in the new
/// session, and says so.
#[test]
fn the_humans_renewal_sends_a_held_message_again() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let a = hold_a(&mut s, &old);
    let t = s.t();
    s.core.request_renewal(t, &c("c1"), human(), "").unwrap();
    s.drain();
    hand_over(&mut s, &old, "handover");
    let new = session(&s);
    let renewed = told(&s, "Session renewed");
    assert!(
        renewed[0].contains("1 message held after the provider's refusals is sent again"),
        "{}",
        renewed[0]
    );
    assert_eq!(s.outcome_of(&a), "queued");
    s.boot(&new);
    let (_, inputs) = s.take_prepare(&new).expect("A again");
    assert_eq!(inputs[0].text, "the same words");
}

/// Review r2 of #1838, case 2c: a held message keeps the goal from going
/// on; the human's `/dismiss` settles it unsent, says so, and the goal
/// continues.
#[test]
fn a_dismissed_held_message_lets_the_goal_go_on() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let a = hold_a(&mut s, &old);
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    let revision = s.obs().goals[0].revision;
    let ask = |s: &mut Sim| {
        s.event(
            &old,
            AdapterEvent::ContinuationRequest {
                request: RequestId::new("r"),
                goal_revision: revision,
            },
        );
        match s.take_request(&old, |r| matches!(r, Request::Continuation { .. })) {
            Some(Request::Continuation { decision, .. }) => decision,
            other => panic!("no decision: {other:?}"),
        }
    };
    assert_eq!(
        ask(&mut s),
        ContinuationDecision::Refuse {
            reason: ContinuationRefusal::PendingHumanOriginal
        },
        "the held message waits for its human first"
    );
    let t = s.t();
    s.core.dismiss_held(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(s.outcome_of(&a), "resolved");
    let told_ = told(&s, "Dismissed: 1 message held");
    assert_eq!(told_.len(), 1, "{told_:?}");
    // The goal goes on: the core resumes it, and the stop hook may too.
    let (turn, inputs) = s.take_prepare(&old).expect("the goal is resumed");
    assert_eq!(inputs[0].text, "Continue working on the goal: write");
    s.event(&old, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    s.complete(&old, &turn, "a step");
    assert!(matches!(ask(&mut s), ContinuationDecision::Continue { .. }));
    // Never sent.
    assert!(
        s.obs().turns.iter().all(|t| !t.originals.contains(&a)
            || matches!(t.result, Some(TurnResult::RefusedBeforeWork { .. }))),
        "A was sent"
    );
    // Nothing left to dismiss: told so.
    let t = s.t();
    s.core.dismiss_held(t, &c("c1"), &human()).unwrap();
    s.drain();
    assert_eq!(told(&s, "Nothing to dismiss").len(), 1);
}

/// The same settlement through `resolve`: a held message is the human's to
/// dismiss or send again, one by one.
#[test]
fn a_held_message_can_be_resolved() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let a = hold_a(&mut s, &old);
    let t = s.t();
    s.core.resolve(t, &a, ResolveAction::SendAgain).unwrap();
    s.drain();
    let (_, inputs) = s.take_prepare(&old).expect("sent again, by the human");
    assert_eq!(inputs[0].text, "the same words");
}

// ---- review r3 of #1838 ---------------------------------------------------

/// A's first two content refusals; its third attempt prepared and committed
/// (running), not ended.
fn a_third_attempt_running(s: &mut Sim, sid: &SessionId) -> (OriginalId, TurnId) {
    let a = s.say("c1", "the same words");
    for _ in 0..CONTENT_REFUSALS - 1 {
        s.advance(60_000);
        refuse(s, sid, true);
    }
    s.advance(60_000);
    let (turn, inputs) = s.take_prepare(sid).expect("A's third attempt");
    assert_eq!(inputs[0].text, "the same words");
    s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(sid, |r| matches!(r, Request::Commit { .. }));
    (a, turn)
}

/// The running attempt of A refused for its content: A is held.
fn refuse_running(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    refused_content(s, sid);
    s.outcome(sid, turn, UNAVAILABLE);
}

/// Review r3 of #1838, case 2: the human asks for a renewal while A's third
/// attempt runs, with nothing held; that attempt is refused and A is held.
/// The renewal does not send A: the human did not decide on it. Also across
/// a restart before the handover.
#[test]
fn a_pending_renewal_does_not_release_a_message_held_after_it() {
    for restart in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let mut s = Sim::with(quick(), Store::open(&path).unwrap(), caps());
        let old = s.conversation("c1", "alpha");
        s.say("c1", "first");
        s.serve(&old, "first answer");
        let (a, turn) = a_third_attempt_running(&mut s, &old);
        let t = s.t();
        s.core.request_renewal(t, &c("c1"), human(), "").unwrap();
        s.drain();
        refuse_running(&mut s, &old, &turn);
        assert!(held(&s, &a), "restart {restart}: A was not held");
        assert_eq!(
            told(&s, "Not started: the provider refused your message 3 times").len(),
            1
        );
        if restart {
            let now = s.now + 10;
            drop(s);
            s = Sim::reopen(&path, quick(), caps(), now);
            s.boot(&old);
        }
        hand_over(&mut s, &old, "handover");
        let new = session(&s);
        assert_ne!(new, old);
        assert!(held(&s, &a), "restart {restart}: A was released");
        assert!(!told(&s, "Session renewed")[0].contains("held"));
        s.boot(&new);
        assert!(
            s.take_prepare(&new).is_none(),
            "restart {restart}: A was sent"
        );
    }
}

/// The same, then the human asks again, A held now: their new decision
/// releases it.
#[test]
fn a_later_request_releases_what_is_held_then() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let (a, turn) = a_third_attempt_running(&mut s, &old);
    let t = s.t();
    s.core.request_renewal(t, &c("c1"), human(), "").unwrap();
    s.drain();
    refuse_running(&mut s, &old, &turn);
    assert!(held(&s, &a));
    let t = s.t();
    s.core.request_renewal(t, &c("c1"), human(), "").unwrap();
    s.drain();
    hand_over(&mut s, &old, "handover");
    let new = session(&s);
    assert_eq!(s.outcome_of(&a), "queued");
    assert!(told(&s, "Session renewed")[0].contains("1 message held"));
    s.boot(&new);
    let (_, inputs) = s.take_prepare(&new).expect("A again");
    assert_eq!(inputs[0].text, "the same words");
}

/// A held message the human asked to release, dismissed during the
/// handover: it stays dismissed, never sent.
#[test]
fn a_message_dismissed_during_the_handover_is_not_sent() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let a = hold_a(&mut s, &old);
    let t = s.t();
    s.core.request_renewal(t, &c("c1"), human(), "").unwrap();
    s.drain();
    let (hturn, _) = s.start(&old);
    let t = s.t();
    s.core.dismiss_held(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.complete(&old, &hturn, "handover");
    let new = session(&s);
    assert_ne!(new, old);
    assert_eq!(s.outcome_of(&a), "resolved");
    assert!(!told(&s, "Session renewed")[0].contains("held"));
    s.boot(&new);
    assert!(s.take_prepare(&new).is_none(), "A was sent");
}

/// Review r3 of #1838, case 2b: two messages of one human in one turn, X
/// at its third content refusal, Y at its first: the human hears both, the
/// hold with X and the retry with Y and its time.
#[test]
fn a_mixed_batch_tells_the_hold_and_the_retry() {
    let mut no_steer = caps();
    no_steer.steer = false;
    let mut s = Sim::with(quick(), Store::memory().unwrap(), no_steer);
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let x = s.say("c1", "X words");
    for _ in 0..CONTENT_REFUSALS - 1 {
        s.advance(60_000);
        let (_, texts) = refuse(&mut s, &old, true);
        assert_eq!(texts, ["X words"]);
    }
    // Z runs while X's retry comes due and Y arrives: X and Y go together.
    s.say("c1", "Z words");
    let (z, inputs) = s.take_prepare(&old).expect("Z");
    assert_eq!(inputs[0].text, "Z words");
    s.event(&old, AdapterEvent::Prepared { turn: z.clone() });
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    let y = s.say("c1", "Y words");
    let due = retry_at(&s, &x).expect("X waits").0;
    s.advance(due.saturating_sub(s.now) + 1);
    s.complete(&old, &z, "Z answered");
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["X words", "Y words"], "one turn");
    assert!(held(&s, &x), "X held");
    let y_retry = retry_at(&s, &y).expect("Y waits for its retry");
    let d = s.obs().deliveries;
    let hold = d
        .iter()
        .find(|d| {
            d.text
                .starts_with("Not started: the provider refused your message 3")
        })
        .expect("the hold was told");
    assert_eq!(hold.covers, vec![x.clone()]);
    let retry = d
        .iter()
        .rev()
        .find(|d| d.text.starts_with("Not started (") && d.covers.contains(&y))
        .expect("the retry was told");
    assert_eq!(retry.covers, vec![y.clone()]);
    assert!(retry.text.contains("sent again at"), "{}", retry.text);
    // Each replies to its own message (review r4 of #1838).
    assert_ne!(reply_to(&s, &x), reply_to(&s, &y));
    assert_eq!(hold.destination.message, reply_to(&s, &x), "the hold");
    assert_eq!(retry.destination.message, reply_to(&s, &y), "the retry");
    assert!(y_retry.0 > s.now);
}

/// Review r3 of #1838, case 3a: a held message the human sends again, then
/// refused for a quota with a reset (or by a busy harness): it waits for
/// that reset (or its backoff), not held, and is told so. Its old count
/// does not make it a content refusal.
#[test]
fn a_released_message_refused_for_a_quota_keeps_its_reset() {
    for reason in [RefusalReason::Quota, RefusalReason::Busy] {
        let mut s = sim();
        let old = s.conversation("c1", "alpha");
        s.say("c1", "first");
        s.serve(&old, "first answer");
        let a = hold_a(&mut s, &old);
        let t = s.t();
        s.core.resolve(t, &a, ResolveAction::SendAgain).unwrap();
        s.drain();
        let (turn, inputs) = s.take_prepare(&old).expect("sent again, by the human");
        assert_eq!(inputs[0].text, "the same words");
        s.event(&old, AdapterEvent::Prepared { turn: turn.clone() });
        let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
        let reset = (reason == RefusalReason::Quota).then(|| Timestamp(s.now + 3_600_000));
        s.outcome(&old, &turn, TurnResult::RefusedBeforeWork { reason, reset });
        assert!(!held(&s, &a), "{reason:?}: held again");
        let at = retry_at(&s, &a).expect("waits for a retry");
        if let Some(reset) = reset {
            assert_eq!(at, reset, "the quota's reset");
        } else {
            assert!(at.0 < s.now + 24 * 3_600_000, "a backoff");
        }
        let last = s.obs().deliveries.last().unwrap().text.clone();
        assert!(last.starts_with("Not started ("), "{reason:?}: {last}");
    }
}

/// Review r3 of #1838, case 3b: E refused once for its content, then on its
/// retry refused otherwise (not for its content). Distinct B and C refused
/// for their content make the thread's renewal: B and C go at once, E keeps
/// its time.
#[test]
fn a_renewal_sends_only_what_is_retained_for_its_content() {
    let mut s = sim();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let e = s.say("c1", "E words");
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["E words"]);
    s.advance(60_000);
    let (_, texts) = refuse(&mut s, &old, false);
    assert_eq!(texts, ["E words"], "E's retry");
    let e_retry = retry_at(&s, &e).expect("E waits");
    s.say("c1", "B words");
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["B words"]);
    s.say("c1", "C words");
    let (_, texts) = refuse(&mut s, &old, true);
    assert_eq!(texts, ["C words"]);
    assert!(s.obs().conversations[0].renewal_due.is_some(), "the thread");
    hand_over(&mut s, &old, "handover");
    let new = session(&s);
    assert_ne!(new, old);
    assert_eq!(retry_at(&s, &e), Some(e_retry), "E's time moved");
    s.boot(&new);
    let (_, inputs) = s.take_prepare(&new).expect("B and C");
    let texts: Vec<_> = inputs.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, ["B words", "C words"]);
}
