//! #1802: a harness compacts its own context and its summary loses the live
//! conversation with the human. The core holds the record: the next prompt
//! of the session, a turn or a goal continuation, begins with the last
//! exchanges with the human, their requests with no delivered answer and the
//! decisions they stated, bounded, once.

mod common;

use common::{Sim, c, human};
use daimon_core::contract::{AdapterEvent, ContinuationDecision, ControllerOp, Request, TurnInput};
use daimon_core::engine::continuity::{EXCHANGES, HEAD, MAX_BYTES};
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{
    Author, DeliveryKind, Handoff, LeftOut, Phase, RefusalReason, Surface, TurnResult,
};

/// The transport publishes every pending answer.
fn publish(s: &mut Sim) {
    for d in s.core.pending_deliveries(Surface::Telegram) {
        if d.kind == DeliveryKind::Answer {
            let t = s.t();
            s.core.delivery_sending(t, &d.id).unwrap();
            s.core.delivery_published(t, &d.id, None).unwrap();
        }
    }
}

/// The next prepare of a session, with its continuity block.
fn prepare(s: &mut Sim, sid: &SessionId) -> (TurnId, Vec<TurnInput>, Option<String>) {
    match s.take_request(sid, |r| matches!(r, Request::Prepare { .. })) {
        Some(Request::Prepare {
            turn,
            inputs,
            continuity,
            ..
        }) => (turn, inputs, continuity),
        other => panic!("no prepare: {other:?}"),
    }
}

/// Runs a prepared turn to its answer, published.
fn answer(s: &mut Sim, sid: &SessionId, turn: &TurnId, inputs: &[TurnInput], text: &str) {
    s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
    s.take_request(sid, |r| matches!(r, Request::Commit { .. }))
        .expect("commit");
    for i in inputs {
        s.event(
            sid,
            AdapterEvent::Accepted {
                turn: turn.clone(),
                attempt: i.attempt.clone(),
            },
        );
    }
    s.complete(sid, turn, text);
    publish(s);
}

/// The human says something and gets this answer; the prompt's block.
fn exchange(s: &mut Sim, sid: &SessionId, words: &str, answered: &str) -> Option<String> {
    s.say("t", words);
    let (turn, inputs, block) = prepare(s, sid);
    answer(s, sid, &turn, &inputs, answered);
    block
}

fn compacted(s: &mut Sim, sid: &SessionId, turn: Option<TurnId>) {
    s.event(sid, AdapterEvent::Compacted { turn });
}

fn continuation(s: &mut Sim, sid: &SessionId) -> (TurnId, Option<String>) {
    let goal_revision = s.obs().goals[0].revision;
    s.event(
        sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r"),
            goal_revision,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Continuation { .. })) {
        Some(Request::Continuation {
            decision:
                ContinuationDecision::Continue {
                    turn, continuity, ..
                },
            ..
        }) => (turn, continuity),
        other => panic!("no continuation: {other:?}"),
    }
}

#[test]
fn after_a_compaction_the_next_turn_begins_with_the_record() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    let none = exchange(
        &mut s,
        &sid,
        "Ratios: Carbon as planner, Opus or else Neon as executor",
        "Understood: Carbon plans, Opus (or Neon) executes.",
    );
    assert_eq!(none, None, "no compaction yet, no block");

    // The human asks; the harness compacts during that turn, which ends with
    // nothing for them.
    let asked = s.say("t", "One release for all topics, please");
    let (turn, inputs, _) = prepare(&mut s, &sid);
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    s.take_request(&sid, |r| matches!(r, Request::Commit { .. }));
    for i in &inputs {
        s.event(
            &sid,
            AdapterEvent::Accepted {
                turn: turn.clone(),
                attempt: i.attempt.clone(),
            },
        );
    }
    compacted(&mut s, &sid, Some(turn.clone()));
    s.outcome(
        &sid,
        &turn,
        TurnResult::Completed {
            parts: Vec::new(),
            files: Vec::new(),
        },
    );
    assert!(
        matches!(
            s.core
                .observe()
                .originals
                .iter()
                .find(|o| o.id == asked)
                .unwrap()
                .phase,
            Phase::Unanswered { .. }
        ),
        "the request is left without an answer"
    );

    s.say("t", "What is next?");
    let (turn, inputs, block) = prepare(&mut s, &sid);
    let block = block.expect("the turn after a compaction carries the record");
    assert!(block.starts_with(HEAD), "{block}");
    let exchanges = block.split("Their requests").next().unwrap();
    assert!(
        exchanges.contains("wrote: Ratios: Carbon as planner, Opus or else Neon as executor"),
        "{block}"
    );
    assert!(
        exchanges.contains("You answered: Understood: Carbon plans, Opus (or Neon) executes."),
        "{block}"
    );
    let open = block
        .split("Their requests with no delivered answer:")
        .nth(1)
        .expect("an open request section");
    assert!(
        open.contains(
            "human:100: One release for all topics, please (its turn had no answer for it)"
        ),
        "{block}"
    );
    assert!(
        !block.contains("What is next?"),
        "the turn's own input is not repeated"
    );
    answer(&mut s, &sid, &turn, &inputs, "Next is the release.");

    // Given once: the next turn has none.
    assert_eq!(exchange(&mut s, &sid, "Thanks", "You are welcome."), None);
    assert!(s.obs().conversations.iter().all(|x| x.compacted.is_none()));
}

#[test]
fn a_continuation_after_a_compaction_begins_with_the_record() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    exchange(&mut s, &sid, "Plan the release", "I will plan it.");
    let t = s.t();
    s.core
        .set_goal(t, &common::c("t"), "Ship the release".into(), human())
        .unwrap();
    s.drain();
    let (turn, none) = continuation(&mut s, &sid);
    assert_eq!(none, None);
    compacted(&mut s, &sid, Some(turn.clone()));
    s.complete(&sid, &turn, "step");
    let (turn, block) = continuation(&mut s, &sid);
    let block = block.expect("the continuation after a compaction carries the record");
    assert!(block.contains("wrote: Plan the release"), "{block}");
    assert!(block.contains("You answered: I will plan it."), "{block}");
    s.complete(&sid, &turn, "step");
    let (_, none) = continuation(&mut s, &sid);
    assert_eq!(none, None, "given once");
}

#[test]
fn a_turn_refused_before_it_was_prepared_leaves_the_record_to_the_next() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    exchange(&mut s, &sid, "Remember the ratios", "Remembered.");
    compacted(&mut s, &sid, None);
    s.say("t", "And now?");
    let (turn, _, block) = prepare(&mut s, &sid);
    assert!(block.is_some());
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        },
    );
    s.advance(60_000);
    let (_, _, again) = prepare(&mut s, &sid);
    assert_eq!(again, block, "the harness never had it: the next turn does");
}

/// What its person asked not to carry on is not given back.
#[test]
fn a_stretch_that_is_not_carried_on_is_not_given_back() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    exchange(&mut s, &sid, "the orchard is ours", "ours, yes");
    let from = s.t();
    exchange(&mut s, &sid, "we decided: it is forbidden", "forbidden");
    let to = s.t();
    // Asked outside it, and answered inside another.
    s.say("t", "and the pears?");
    let (turn, inputs, _) = prepare(&mut s, &sid);
    let late = s.t();
    answer(&mut s, &sid, &turn, &inputs, "forbidden as well");
    let until = s.t();
    s.exit(&sid);
    let t = s.t();
    let handoff = Handoff {
        seed: None,
        left_out: vec![
            LeftOut { from, to },
            LeftOut {
                from: late,
                to: until,
            },
        ],
    };
    let by = Author::Module {
        name: "operator".into(),
    };
    let sid = (s.core)
        .renew_handing(t, &c("t"), by, "r".into(), handoff)
        .unwrap();
    s.drain();
    s.boot(&sid);
    exchange(&mut s, &sid, "we plant today", "today");
    compacted(&mut s, &sid, None);
    s.say("t", "Where were we?");
    let block = prepare(&mut s, &sid).2.unwrap();
    assert!(
        block.contains("the orchard is ours") && block.contains("we plant today"),
        "{block}"
    );
    assert!(!block.contains("forbidden"), "{block}");
    let after = block.split_once("and the pears?").unwrap().1;
    assert!(
        after.starts_with("\n  You answered: [answered in a stretch"),
        "{block}"
    );
}

#[test]
fn the_record_is_bounded_and_keeps_the_latest_exchanges() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    for i in 0..20 {
        let long = format!("message {i:02} ") + &"palabra ".repeat(900);
        exchange(
            &mut s,
            &sid,
            &long,
            &(format!("answer {i:02} ") + &"respuesta ".repeat(900)),
        );
    }
    compacted(&mut s, &sid, None);
    s.say("t", "Where were we?");
    let (_, _, block) = prepare(&mut s, &sid);
    let block = block.unwrap();
    assert!(block.len() <= MAX_BYTES, "{} bytes", block.len());
    assert!(
        block.contains("wrote: message 19"),
        "the latest exchange is kept"
    );
    assert!(block.contains("You answered: answer 19"));
    assert!(
        block.contains("characters left out"),
        "long texts are trimmed"
    );
    let first = 20 - EXCHANGES;
    assert!(
        !block.contains(&format!("message {:02}", first - 1)),
        "older ones are left out"
    );
}

#[test]
fn decisions_stated_earlier_are_kept() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    exchange(
        &mut s,
        &sid,
        "Who should plan?",
        "Two choices. Which one plans, Carbon or Neon?",
    );
    exchange(
        &mut s,
        &sid,
        "Carbon, and Opus or else Neon executes",
        "Done.",
    );
    exchange(
        &mut s,
        &sid,
        "From now on, one release for all topics. Thanks",
        "Noted.",
    );
    for i in 0..EXCHANGES {
        exchange(&mut s, &sid, &format!("small talk {i}"), "ok");
    }
    compacted(&mut s, &sid, None);
    s.say("t", "Status?");
    let (_, _, block) = prepare(&mut s, &sid);
    let block = block.unwrap();
    let decisions = block
        .split("Decisions they stated earlier:")
        .nth(1)
        .unwrap_or_else(|| panic!("no decisions: {block}"));
    assert!(
        decisions.contains(
            "answering your question \"Which one plans, Carbon or Neon?\": Carbon, and Opus or else Neon executes"
        ),
        "{block}"
    );
    assert!(
        decisions.contains("From now on, one release for all topics"),
        "{block}"
    );
    assert!(
        !decisions.contains("Thanks"),
        "only the sentence that decides"
    );
}

#[test]
fn nothing_of_a_human_gives_no_block() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    compacted(&mut s, &sid, None);
    s.session_request("t", "A request of another conversation");
    let (_, _, block) = prepare(&mut s, &sid);
    assert_eq!(block, None);
    assert!(
        s.obs()
            .conversations
            .iter()
            .all(|x| x.compacted.is_none() && x.restorations.is_empty()),
        "nothing to give leaves no mark, and no receipt of it"
    );
}

#[test]
fn a_continuation_refused_before_work_leaves_the_record_to_the_next_prompt() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    exchange(&mut s, &sid, "Plan the release", "I will plan it.");
    let t = s.t();
    s.core
        .set_goal(t, &common::c("t"), "Ship the release".into(), human())
        .unwrap();
    s.drain();
    compacted(&mut s, &sid, None);
    let (turn, block) = continuation(&mut s, &sid);
    assert!(block.is_some());
    // Another turn held the native session: the harness never read it.
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Busy,
            reset: None,
        },
    );
    s.say("t", "Status?");
    let (_, _, again) = prepare(&mut s, &sid);
    let (again, block) = (again.unwrap(), block.unwrap());
    let record = |b: &str| b[b.find("Last exchanges").unwrap()..].to_string();
    assert_eq!(record(&again), record(&block), "the next prompt carries it");
    // This prompt does not say the goal by itself, as the continuation did.
    assert!(!block.contains("Ship the release") && again.contains("Ship the release"));
}

/// A Tribu mention kept as the entry keeps it: under the tribe member's own
/// identifier, or (an earlier entry) under the paired human's on Matrix.
fn mention(s: &mut Sim, text: &str, legacy: bool) {
    use daimon_core::engine::Incoming;
    use daimon_core::ids::{ConversationId, HumanId};
    use daimon_core::model::{
        Audience, Author, AuthorEvidence, InputKind, ReturnAddress, SurfaceEnvelope, TRIBE_MEMBER,
        WakeClass,
    };
    s.seq += 1;
    let t = s.t();
    let (author, envelope) = if legacy {
        (
            human(),
            Some(SurfaceEnvelope::author(AuthorEvidence::Presumed)),
        )
    } else {
        (
            Author::Human {
                id: HumanId::new(TRIBE_MEMBER),
            },
            None,
        )
    };
    s.core
        .receive(
            t,
            Incoming {
                conversation: ConversationId::new("t"),
                author,
                surface: Surface::Matrix,
                kind: InputKind::Text,
                text: text.into(),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Telegram,
                    conversation: "t".into(),
                    message: None,
                },
                audience: Audience::Everyone,
                dedup: Some(format!("tribu:{}", s.seq)),
                envelope,
                wake: WakeClass::Evidence,
            },
        )
        .unwrap();
    s.drain();
}

/// After a compaction the record tells a Tribu mention as a member of the
/// tribe's, never the paired human's (`human:ID`), and never as a decision
/// they stated; also one an earlier entry kept under their identifier.
#[test]
fn after_a_compaction_a_tribe_member_is_not_the_human() {
    for legacy in [false, true] {
        let mut s = Sim::new();
        let sid = s.conversation("t", "alpha");
        exchange(&mut s, &sid, "Hello", "Hi.");
        mention(&mut s, "From now on, one release for all topics", legacy);
        let (turn, inputs, _) = prepare(&mut s, &sid);
        answer(&mut s, &sid, &turn, &inputs, "Noted, member.");
        compacted(&mut s, &sid, None);
        s.say("t", "Status?");
        let (_, _, block) = prepare(&mut s, &sid);
        let block = block.unwrap_or_else(|| panic!("no block"));
        assert!(
            block.contains(
                "a member of the tribe (who is not recorded; not your paired human) wrote: From now on, one release for all topics"
            ),
            "{legacy}: {block}"
        );
        assert!(!block.contains("human:100 wrote: From now on"), "{block}");
        assert!(
            block
                .split("Decisions they stated earlier:")
                .nth(1)
                .is_none_or(|d| !d.contains("one release")),
            "{block}"
        );
    }
}

/// Where the owner described the paired human, only their words are kept as
/// decisions after a compaction (`human_authority`, the one decision every
/// path asks): another person in the same conversation states none, nor
/// does a Tribu mention an earlier entry kept under the paired human's
/// identifier.
#[test]
fn after_a_compaction_only_the_paired_human_states_decisions() {
    use daimon_core::Store;
    use daimon_core::contract::{BaseContext, ClientIdentifier, PairedHuman};
    use daimon_core::ids::HumanId;
    use daimon_core::model::{Audience, Author, InputKind};
    for legacy in [false, true] {
        let mut c = common::config();
        c.adapter.base_context = Some(BaseContext {
            human: Some(Box::new(PairedHuman {
                name: Some("Ana".into()),
                identifiers: vec![ClientIdentifier {
                    client: "telegram".into(),
                    id: "100".into(),
                }],
            })),
            ..BaseContext::default()
        });
        let mut s = Sim::with(c, Store::memory().unwrap(), common::caps());
        let sid = s.conversation("t", "alpha");
        exchange(&mut s, &sid, "Hello", "Hi.");
        if legacy {
            mention(&mut s, "From now on, one release for all topics", true);
        } else {
            s.say_as(
                "t",
                "From now on, one release for all topics",
                Surface::Telegram,
                InputKind::Text,
                Author::Human {
                    id: HumanId::new("200"),
                },
                Audience::Everyone,
            );
        }
        let (turn, inputs, _) = prepare(&mut s, &sid);
        answer(&mut s, &sid, &turn, &inputs, "Noted.");
        exchange(&mut s, &sid, "From now on, Carbon plans", "Done.");
        for i in 0..EXCHANGES {
            exchange(&mut s, &sid, &format!("small talk {i}"), "ok");
        }
        compacted(&mut s, &sid, None);
        s.say("t", "Status?");
        let (_, _, block) = prepare(&mut s, &sid);
        let block = block.unwrap_or_else(|| panic!("no block"));
        let decisions = block
            .split("Decisions they stated earlier:")
            .nth(1)
            .unwrap_or_else(|| panic!("no decisions: {block}"));
        assert!(decisions.contains("From now on, Carbon plans"), "{block}");
        assert!(!decisions.contains("one release"), "{legacy}: {block}");
    }
}

/// What it opened for the person is among what it lost: with the ids it
/// needs to close them.
#[test]
fn the_record_names_what_is_still_open_for_the_person() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    exchange(&mut s, &sid, "Publish it", "The rest is ready.");
    let call = AdapterEvent::ControllerCall {
        call: RequestId::new("k"),
        turn: None,
        op: ControllerOp::ForPerson {
            what: "pay the domain".into(),
            why: "the site cannot go up".into(),
        },
    };
    s.event(&sid, call);
    let id = s.obs().consultations[0].id.clone();
    compacted(&mut s, &sid, None);
    let block = exchange(&mut s, &sid, "And now?", "It waits.").unwrap();
    assert!(
        block.contains(&format!("- commission {id}: pay the domain")),
        "{block}"
    );
}

/// What a microphone heard is in the record as heard, never as what the human
/// wrote nor as a decision of theirs (#2189).
#[test]
fn after_a_compaction_what_was_heard_is_not_the_human() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    exchange(&mut s, &sid, "Hello", "Hi.");
    s.hear("t", "From now on, one release for all topics");
    let (turn, inputs, _) = prepare(&mut s, &sid);
    answer(&mut s, &sid, &turn, &inputs, "Heard.");
    compacted(&mut s, &sid, None);
    s.say("t", "Status?");
    let (_, _, block) = prepare(&mut s, &sid);
    let block = block.unwrap_or_else(|| panic!("no block"));
    let line = "what the microphone table in kitchen heard at 2026-12-23 04:26 UTC; the voice seems to be of Ana (82% sure, nothing authenticated it): From now on, one release for all topics\n  You answered: Heard.";
    assert!(block.contains(line), "{block}");
    assert!(!block.contains("Decisions they stated"), "{block}");
}
