//! Controlled session renewal for every conversation (#1822): the policy
//! marks a renewal due from the adapter's health signals, warns once before,
//! renews only at rest after a handover turn the conversation writes, falls
//! back to the core's seed where that turn fails, and the human's `/renew`,
//! a postponement and the conversation's own controller call take the same
//! path.

mod common;

use common::{Sim, c, human};
use daimon_core::CoreError;
use daimon_core::contract::{
    AdapterEvent, ControllerOp, ControllerRefusal, ControllerReply, HealthReport, Request,
};
use daimon_core::events::EventKind;
use daimon_core::ids::SessionId;
use daimon_core::model::{Author, RefusalReason, TurnResult};

fn health(s: &mut Sim, sid: &SessionId, report: HealthReport) {
    s.event(sid, AdapterEvent::Health { health: report });
}

fn compactions(s: &mut Sim, sid: &SessionId, n: u32) {
    health(
        s,
        sid,
        HealthReport {
            compactions: Some(n),
            ..HealthReport::default()
        },
    );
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
    let mut s = Sim::new();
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
    let mut s = Sim::new();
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

/// A provider that refuses the whole thread: renewed at the next rest; the
/// handover turn is refused too, so the core's seed stands in and the human
/// is told why. The refused message goes to the new session. A renewed
/// session the provider refuses again, before it served a turn, is not
/// renewed in a loop.
#[test]
fn a_refused_thread_falls_back_to_the_core_seed_and_does_not_loop() {
    let mut s = Sim::new();
    let old = s.conversation("c1", "alpha");
    s.say("c1", "first");
    s.serve(&old, "first answer");
    let refused = s.say("c1", "refused message");
    // Refused before the harness took it (no acceptance).
    let (turn, _) = s.take_prepare(&old).unwrap();
    s.event(&old, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    health(
        &mut s,
        &old,
        HealthReport {
            thread_refused: Some("flagged for possible cybersecurity risk".into()),
            ..HealthReport::default()
        },
    );
    let refusal = TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Unavailable,
        reset: None,
    };
    s.outcome(&old, &turn, refusal.clone());
    let (hturn, _) = s.take_prepare(&old).expect("the handover turn");
    s.event(
        &old,
        AdapterEvent::Prepared {
            turn: hturn.clone(),
        },
    );
    let _ = s.take_request(&old, |r| matches!(r, Request::Commit { .. }));
    s.outcome(&old, &hturn, refusal.clone());
    let new = session(&s);
    assert_ne!(new, old);
    s.boot(&new);
    let seed = seed(&s, &new);
    assert!(
        seed.contains("No handover could be written (the handover turn was refused"),
        "{seed}"
    );
    let renewed = told(&s, "Session renewed");
    assert!(
        renewed[0].contains("No handover could be written")
            && renewed[0].contains("refuses this native thread"),
        "{}",
        renewed[0]
    );
    assert!(!renewals(&s)[0].2);
    // The refused message is sent again, to the new session, at once.
    let (turn, inputs) = s.take_prepare(&new).expect("sent again");
    assert!(inputs.iter().any(|i| i.original == refused));
    s.event(&new, AdapterEvent::Prepared { turn: turn.clone() });
    let _ = s.take_request(&new, |r| matches!(r, Request::Commit { .. }));
    // Refused there too, before it served anything: shown, not renewed.
    health(
        &mut s,
        &new,
        HealthReport {
            thread_refused: Some("flagged again".into()),
            ..HealthReport::default()
        },
    );
    s.outcome(&new, &turn, refusal);
    assert!(s.obs().conversations[0].renewal_due.is_none());
    assert_eq!(session(&s), new);
    assert_eq!(renewals(&s).len(), 1);
}

/// The advance warning: once per approach, to the human at once and to the
/// conversation inside its next turn; then the renewal at the first rest
/// after the threshold.
#[test]
fn a_renewal_is_warned_once_before_it_comes() {
    let mut s = Sim::new();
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
    let mut s = Sim::new();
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
    let mut s = Sim::new();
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
    let mut s = Sim::new();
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
    let mut s = Sim::new();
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
    let mut s = Sim::new();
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
