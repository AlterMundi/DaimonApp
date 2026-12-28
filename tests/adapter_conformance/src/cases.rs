//! The cases of A.4. Each creates its own context and returns a failure
//! message or `Ok`.

use std::time::Duration;

use daimon_core::contract::{
    Capabilities, ControllerOp, ControllerRefusal, ControllerReply, DURING_TURN, InterruptSupport,
};
use daimon_core::ids::{ConversationId, HarnessName, HumanId, OriginalId, Timestamp};
use daimon_core::model::{
    AttemptState, AttemptVia, Audience, Author, ConsultationState, DeliveryKind, Embodiment,
    GoalStatus, HoldScope, InputKind, ResolveAction, Surface, TurnResult,
};
use daimon_core::observe::Observation;

use crate::{AdapterSpec, Ctx, HUMAN, Outcome, ensure};

/// A conformance case.
pub struct Case {
    /// Name.
    pub name: &'static str,
    /// The capabilities it needs.
    pub needs: fn(&Capabilities) -> bool,
    /// The case.
    pub run: fn(&AdapterSpec, &str, &Capabilities) -> Outcome,
}

fn any(_: &Capabilities) -> bool {
    true
}
fn steer_incorporates(c: &Capabilities) -> bool {
    c.steer
}
fn native_goal(c: &Capabilities) -> bool {
    c.native_goal.is_some() && c.controller_tools
}
fn controller(c: &Capabilities) -> bool {
    c.controller_tools
}
fn external(c: &Capabilities) -> bool {
    c.external_writer
}
fn resume(c: &Capabilities) -> bool {
    c.resume
}

/// Every case of the suite.
pub fn all_cases() -> Vec<Case> {
    vec![
        Case {
            name: "two_phase_submit",
            needs: any,
            run: two_phase_submit,
        },
        Case {
            name: "worker_dies_before_commit_not_sent",
            needs: any,
            run: dies_before_commit,
        },
        Case {
            name: "exactly_one_terminal_outcome",
            needs: any,
            run: one_terminal_outcome,
        },
        Case {
            name: "uncertain_on_missing_outcome",
            needs: any,
            run: uncertain_on_missing_outcome,
        },
        Case {
            name: "uncertain_after_worker_dies_exposed",
            needs: any,
            run: uncertain_after_crash,
        },
        Case {
            name: "quota_refused_before_work_no_provider_change",
            needs: any,
            run: quota_refused,
        },
        Case {
            name: "quota_after_work_goes_to_reconciliation",
            needs: any,
            run: quota_after_work,
        },
        Case {
            name: "retained_unsent_retried_never_uncertain",
            needs: any,
            run: retained_unsent,
        },
        Case {
            name: "restart_recovers_late_outcome",
            needs: resume,
            run: restart_recovery,
        },
        Case {
            name: "restart_keeps_a_healthy_turn",
            needs: resume,
            run: restart_keeps_turn,
        },
        Case {
            name: "stop_after_a_core_crash_waits_for_the_writer",
            needs: resume,
            run: stop_after_crash,
        },
        Case {
            name: "declined_steer_stays_queued",
            needs: |c| c.steer,
            run: declined_steer,
        },
        Case {
            name: "steer_offered_for_every_input_kind",
            needs: steer_incorporates,
            run: steer_every_kind,
        },
        Case {
            name: "lost_steer_ack_across_restart",
            needs: |c| c.steer && c.resume,
            run: lost_steer_ack,
        },
        Case {
            name: "lost_steer_ack_identical_text_needs_its_own_evidence",
            needs: |c| c.steer && c.resume,
            run: lost_steer_identical,
        },
        Case {
            name: "interrupt_affects_one_turn",
            needs: |c| c.interrupt.is_some(),
            run: interrupt_one,
        },
        Case {
            name: "steer_emulated_by_a_stop_at_rest",
            needs: |c| !c.steer && c.interrupt_at_rest,
            run: steer_by_rest,
        },
        Case {
            name: "relocate_settles_only_when_confirmed",
            needs: any,
            run: relocate,
        },
        Case {
            name: "controller_outside_turn",
            needs: controller,
            run: controller_outside_turn,
        },
        Case {
            name: "stale_capability_after_select_harness",
            needs: controller,
            run: stale_capability,
        },
        Case {
            name: "goal_continues_while_progressing",
            needs: native_goal,
            run: goal_continues,
        },
        Case {
            name: "goal_pauses_on_repetition_and_stays_open",
            needs: native_goal,
            run: goal_brakes,
        },
        Case {
            name: "goal_pauses_on_empty_continuations",
            needs: native_goal,
            run: goal_empty,
        },
        Case {
            name: "goal_pauses_when_idle_not_while_it_works",
            needs: native_goal,
            run: goal_idle,
        },
        Case {
            name: "hold_suppresses_continuation",
            needs: native_goal,
            run: hold_suppresses_continuation,
        },
        Case {
            name: "stale_or_paused_goal_never_continues",
            needs: native_goal,
            run: stale_or_paused_goal,
        },
        Case {
            name: "pending_human_original_goes_first",
            needs: native_goal,
            run: human_goes_first,
        },
        Case {
            name: "goal_pause_correction_restart_sequence",
            needs: native_goal,
            run: j5_j7_sequence,
        },
        Case {
            name: "answer_on_each_originals_surface",
            needs: any,
            run: answer_each_surface,
        },
        Case {
            name: "consultation_one_owner_one_answer",
            needs: controller,
            run: consultation,
        },
        Case {
            name: "turn_completes_with_modules_stalled",
            needs: any,
            run: modules_stalled,
        },
        Case {
            name: "stripped_environment_and_version_change",
            needs: any,
            run: environment_and_version,
        },
        Case {
            name: "external_writer_reported_as_original",
            needs: external,
            run: external_writer,
        },
        Case {
            name: "identity_mismatch_leaves_originals_queued",
            needs: any,
            run: identity_mismatch,
        },
    ]
}

fn ctx(a: &AdapterSpec, p: &str, c: &Capabilities) -> Result<Ctx, String> {
    Ctx::new(a, p, c.clone(), |_| {})
}

fn answers(o: &Observation, conv: &str, kind: DeliveryKind) -> Vec<String> {
    o.deliveries
        .iter()
        .filter(|d| d.kind == kind && d.destination.conversation.starts_with(conv))
        .map(|d| d.text.clone())
        .collect()
}

fn two_phase_submit(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say("c1", "Hello there")?;
    x.wait_outcome(&id, "settled")?;
    let trace = x.host().trace.join("\n");
    let prepare = trace.find("\"op\":\"prepare\"").ok_or("no prepare")?;
    let prepared = trace.find("\"event\":\"prepared\"").ok_or("no prepared")?;
    let commit = trace.find("\"op\":\"commit\"").ok_or("no commit")?;
    ensure!(
        prepare < prepared && prepared < commit,
        "submit is not two-phase: prepare, prepared, commit"
    );
    let o = x.original(&id);
    ensure!(o.answers == 1, "answered {} times", o.answers);
    let a0 = &o.attempts[0];
    ensure!(
        a0.state == AttemptState::Incorporated,
        "attempt {:?}",
        a0.state
    );
    ensure!(
        o.receipts.incorporation.is_some(),
        "no incorporation receipt"
    );
    x.publish_all()?;
    ensure!(
        x.original(&id).receipts.publication.is_some(),
        "no publication receipt"
    );
    Ok(())
}

fn dies_before_commit(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say("c1", "Fragile [fixture:crash_before_commit_once]")?;
    x.wait_outcome(&id, "settled")?;
    let o = x.original(&id);
    ensure!(o.answers == 1, "answered {} times", o.answers);
    ensure!(o.attempts.len() == 2, "attempts {}", o.attempts.len());
    ensure!(
        o.attempts[0].state == AttemptState::NotSent,
        "first attempt {:?}",
        o.attempts[0].state
    );
    ensure!(x.exposures(&id) == 1, "exposed {} times", x.exposures(&id));
    Ok(())
}

fn one_terminal_outcome(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let ids = [x.say("c1", "one")?, x.say("c2", "two [fixture:parts=3]")?];
    for id in &ids {
        x.wait_outcome(id, "settled")?;
    }
    let o = x.obs();
    for t in &o.turns {
        ensure!(t.state == "finished", "turn {} is {}", t.id, t.state);
    }
    let events = x
        .core()
        .store()
        .events_after(0, 100_000)
        .map_err(|e| e.to_string())?;
    for t in &o.turns {
        let n = events
            .iter()
            .filter(|(_, e)| matches!(&e.kind, daimon_core::events::EventKind::TurnFinished { turn, .. } if turn == &t.id))
            .count();
        ensure!(n == 1, "turn {} finished {n} times", t.id);
    }
    let parts = answers(&o, "c2", DeliveryKind::Answer);
    ensure!(parts.len() == 3, "c2 answer has {} parts", parts.len());
    Ok(())
}

fn uncertain_on_missing_outcome(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say("c1", "Will lose its outcome [fixture:lost_outcome_once]")?;
    x.wait_outcome(&id, "uncertain")?;
    ensure!(
        x.obs()
            .deliveries
            .iter()
            .any(|d| d.kind == DeliveryKind::Notice && d.covers.contains(&id)),
        "no notice"
    );
    // Nobody has to settle it: the next message is served by a new worker,
    // and the lost one is never replayed automatically.
    let other = x.say("c1", "Second message")?;
    x.wait_outcome(&other, "settled")?;
    ensure!(
        x.exposures(&id) == 1,
        "replayed: exposed {} times",
        x.exposures(&id)
    );
    ensure!(x.original(&id).outcome == "uncertain", "relabeled");
    // A human may still decide to send it again.
    x.core()
        .resolve(Timestamp::now(), &id, ResolveAction::SendAgain)
        .map_err(|e| e.to_string())?;
    x.apply();
    x.wait_outcome(&id, "settled")?;
    ensure!(
        x.original(&id).answers == 1,
        "answers {}",
        x.original(&id).answers
    );
    Ok(())
}

fn uncertain_after_crash(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say(
        "c1",
        "Crash after accepting [fixture:crash_after_accept_once,work_first=speak,tool_ms=1500]",
    )?;
    x.wait_outcome(&id, "uncertain")?;
    let next = x.say("c1", "After the crash")?;
    x.wait_outcome(&next, "settled")?;
    ensure!(x.exposures(&id) == 1, "replayed after crash");
    ensure!(x.original(&id).outcome == "uncertain", "relabeled");
    Ok(())
}

/// Waits for the recorded result of a turn of this original that was refused
/// before work. That it is retained lasts only until its retry, which can
/// begin before anybody looks.
fn wait_refused(x: &mut Ctx, id: &OriginalId) -> Outcome {
    x.wait("refused before work", Duration::from_secs(10), |o| {
        o.turns.iter().any(|t| {
            t.originals.contains(id)
                && matches!(t.result, Some(TurnResult::RefusedBeforeWork { .. }))
        })
    })
}

/// The recorded phases and attempts of an original that was refused once: it
/// was retained, then sent once more, and never uncertain.
fn retained_then_sent_once(x: &mut Ctx, id: &OriginalId) -> Outcome {
    let events = x
        .core()
        .store()
        .events_after(0, 100_000)
        .map_err(|e| e.to_string())?;
    let phases: Vec<_> = events
        .iter()
        .filter_map(|(_, e)| match &e.kind {
            daimon_core::events::EventKind::PhaseChanged { original, phase } if original == id => {
                Some(phase.as_str())
            }
            _ => None,
        })
        .collect();
    let retained = phases.iter().filter(|p| **p == "retained_unsent").count();
    ensure!(
        retained == 1
            && phases.last() == Some(&"settled")
            && phases
                .iter()
                .all(|p| matches!(*p, "queued" | "in_flight" | "retained_unsent" | "settled")),
        "not retained once and then settled: {phases:?}"
    );
    let o = x.obs();
    let refused: Vec<_> = o
        .turns
        .iter()
        .filter(|t| {
            t.originals.contains(id)
                && matches!(t.result, Some(TurnResult::RefusedBeforeWork { .. }))
        })
        .map(|t| &t.id)
        .collect();
    let view = x.original(id);
    let (first, last) = (view.attempts.first(), view.attempts.last());
    ensure!(
        refused.len() == 1
            && first.is_some_and(|a| a.turn == *refused[0] && a.state == AttemptState::NotSent)
            && last.is_some_and(|a| a.state == AttemptState::Incorporated)
            && view
                .attempts
                .iter()
                .filter(|a| a.state != AttemptState::NotSent)
                .count()
                == 1,
        "not refused and then sent once: {:?}",
        view.attempts
    );
    ensure!(view.answers == 1, "answers {}", view.answers);
    Ok(())
}

fn quota_refused(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let before = x
        .obs()
        .conversations
        .iter()
        .find(|c| c.id.as_str() == "c1")
        .map(|c| (c.harness.clone(), c.revision, c.session.clone()));
    let id = x.say("c1", "Needs quota [fixture:quota_once]")?;
    wait_refused(&mut x, &id)?;
    let o = x.obs();
    ensure!(
        o.deliveries
            .iter()
            .any(|d| d.kind == DeliveryKind::Notice && d.text.contains("quota")),
        "human not told about the quota"
    );
    x.wait_outcome(&id, "settled")?;
    let after = x
        .obs()
        .conversations
        .iter()
        .find(|c| c.id.as_str() == "c1")
        .map(|c| (c.harness.clone(), c.revision, c.session.clone()));
    ensure!(
        before == after,
        "provider or session changed: {before:?} -> {after:?}"
    );
    retained_then_sent_once(&mut x, &id)?;
    // The refusal is proven before work: either the prompt never reached
    // the harness (an adapter that knows the quota at prepare, like the
    // reference), or the harness refused it before any work and the core
    // recorded the attempt as declined. Either way it is sent once more and
    // never counted as work.
    let o = x.original(&id);
    let refused: Vec<_> = o
        .attempts
        .iter()
        .filter(|a| a.state == AttemptState::NotSent)
        .collect();
    ensure!(refused.len() == 1, "refused attempts {:?}", o.attempts);
    ensure!(
        x.exposures(&id) == 1
            || refused[0]
                .evidence
                .iter()
                .any(|e| e.kind == daimon_core::model::EvidenceKind::Declined),
        "the refused attempt was exposed and not declined"
    );
    Ok(())
}

fn quota_after_work(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say("c1", "Long job [fixture:quota_after_work]")?;
    x.wait_outcome(&id, "reconciliation")?;
    x.idle(700)?;
    let o = x.original(&id);
    ensure!(
        o.attempts.len() == 1,
        "re-entered as a new attempt ({})",
        o.attempts.len()
    );
    let next = x.say("c1", "Next")?;
    x.wait_outcome(&next, "settled")?;
    ensure!(x.original(&id).outcome == "reconciliation", "relabeled");
    Ok(())
}

fn retained_unsent(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say("c1", "Busy first [fixture:busy_once]")?;
    wait_refused(&mut x, &id)?;
    // A worker that goes away now must not relabel the proven fact (F10).
    // Once its retry is under way, that would cut the retry instead.
    if x.original(&id).outcome == "retained_unsent" {
        let sid = x
            .obs()
            .conversations
            .iter()
            .find(|c| c.id.as_str() == "c1")
            .and_then(|c| c.session.clone())
            .ok_or("session")?;
        x.host().crash_worker(&sid);
    }
    x.wait_outcome(&id, "settled")?;
    retained_then_sent_once(&mut x, &id)
}

fn restart_recovery(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say("c1", "Slow [fixture:slow=1500]")?;
    x.wait("turn running", Duration::from_secs(5), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })?;
    x.restart()?;
    x.wait_outcome(&id, "settled")?;
    let o = x.original(&id);
    ensure!(o.answers == 1, "answers {}", o.answers);
    ensure!(x.exposures(&id) == 1, "resent after restart");
    Ok(())
}

/// A turn under way when the core restarts, stopped in order or crashed, is
/// cut by no timer: it is exposed once and gives its one answer, whole.
fn restart_keeps_turn(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    for (ms, crash) in [(3_500, false), (6_500, false), (6_500, true)] {
        let mut x = Ctx::new(a, p, c.clone(), |config| config.turn_deadline_ms = 20_000)?;
        let id = x.say("c1", &format!("Slow [fixture:slow={ms}]"))?;
        x.wait("turn running", Duration::from_secs(5), |o| {
            o.turns.iter().any(|t| t.state == "running")
        })?;
        if crash {
            x.crash()?;
        } else {
            x.restart()?;
        }
        x.wait_outcome(&id, "settled")?;
        // What it served before, it serves after.
        let next = x.say("c1", "And then")?;
        x.wait_outcome(&next, "settled")?;
        let o = x.original(&id);
        ensure!(o.answers == 1, "{ms} ms: answers {}", o.answers);
        ensure!(x.exposures(&id) == 1, "{ms} ms: resent after restart");
        let finals = answers(&x.obs(), "c1", DeliveryKind::Answer);
        ensure!(
            finals.len() == 2 && finals[0].contains("Slow"),
            "{ms} ms: {finals:?}"
        );
    }
    Ok(())
}

/// The turns of this key a fixture harness ran to their end, if it tells.
fn ran_to_the_end(x: &Ctx, key: &str) -> usize {
    std::fs::read_to_string(x.state_dir().join("soak-events.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("terminal") && l.contains(key))
        .count()
}

/// After a crash of the core, the previous writer may still run. A stop is
/// confirmed only once it does not: what the turn would do at its end does
/// not happen after "Stopped", whether the harness obeys an interrupt or not.
fn stop_after_crash(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    for (key, deaf, ms) in [("obeys", "", 4_000), ("deaf", ",deaf", 9_000)] {
        let mut x = Ctx::new(a, p, c.clone(), |config| config.turn_deadline_ms = 20_000)?;
        let id = x.say(
            "c1",
            &format!("Marked [fixture:slow={ms},soak={key}{deaf}]"),
        )?;
        x.wait("turn running", Duration::from_secs(5), |o| {
            o.turns.iter().any(|t| t.state == "running")
        })?;
        x.idle(300)?;
        x.crash()?;
        x.core()
            .stop(
                Timestamp::now(),
                &ConversationId::new("c1"),
                &Author::Human {
                    id: HumanId::new(HUMAN),
                },
            )
            .map_err(|e| e.to_string())?;
        x.apply();
        let state = |o: &Observation| {
            let c = o.conversations.iter().find(|c| c.id.0 == "c1");
            c.and_then(|c| c.stop_state.clone())
        };
        let now = state(&x.obs());
        ensure!(
            now.as_deref() == Some("stopping"),
            "{key}: {now:?} with the writer not asked yet"
        );
        x.wait("stop confirmed", Duration::from_secs(12), |o| {
            state(o).as_deref() == Some("stopped")
        })?;
        let before = ran_to_the_end(&x, key);
        ensure!(
            before == 0 || c.interrupt != Some(InterruptSupport::Native),
            "{key}: the interrupt did not reach the writer"
        );
        x.idle(ms + 500)?;
        ensure!(
            ran_to_the_end(&x, key) == before,
            "{key}: the writer worked on after the confirmed stop"
        );
        ensure!(x.exposures(&id) == 1, "{key}: exposed again");
    }
    Ok(())
}

fn declined_steer(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let first = x.say("c1", "Working [fixture:slow=700]")?;
    x.wait("turn running", Duration::from_secs(5), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })?;
    let second = x.say("c1", "Also this")?;
    x.wait_outcome(&first, "settled")?;
    x.wait_outcome(&second, "settled")?;
    let o = x.original(&second);
    let steer = o.attempts.iter().find(|a| a.via == AttemptVia::Steer);
    match (steer, x.caps.steer, x.profile.as_str()) {
        (Some(s), _, "steer-declines") => ensure!(
            s.state == AttemptState::NotSent,
            "declined steer {:?}",
            s.state
        ),
        (None, true, "steer-declines") => return Err("steer never offered".into()),
        _ => {}
    }
    ensure!(o.answers == 1, "answers {}", o.answers);
    Ok(())
}

fn steer_every_kind(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    if p == "steer-declines" {
        return Ok(());
    }
    let mut x = ctx(a, p, c)?;
    let first = x.say("c1", "Working [fixture:slow=900]")?;
    x.wait("turn running", Duration::from_secs(5), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })?;
    let kinds = [
        (InputKind::Text, "plain"),
        (
            InputKind::QuotedReply {
                quoted: "earlier".into(),
            },
            "quoted",
        ),
        (InputKind::VoiceTranscript, "voice transcript"),
        (InputKind::File, "file caption"),
    ];
    let mut ids = Vec::new();
    for (kind, text) in kinds {
        ids.push(x.say_as("c1", text, Surface::Telegram, kind, Audience::Everyone)?);
    }
    x.wait_outcome(&first, "settled")?;
    for id in &ids {
        x.wait_outcome(id, "settled")?;
        let o = x.original(id);
        ensure!(
            o.attempts.first().is_some_and(
                |a| a.via == AttemptVia::Steer && a.state == AttemptState::Incorporated
            ),
            "{:?} was not steered: {:?}",
            o.kind,
            o.attempts
        );
        ensure!(o.answers == 1, "answers {}", o.answers);
    }
    Ok(())
}

fn lost_steer_ack(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    if p == "steer-declines" {
        return Ok(());
    }
    // The held turn shows nothing for 2 s: the deadline must not be the same.
    let mut x = Ctx::new(a, p, c.clone(), |config| config.turn_deadline_ms = 6_000)?;
    let first = x.say("c1", "Holding [fixture:hold,steer_silent]")?;
    x.wait("turn running", Duration::from_secs(5), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })?;
    let steer = x.say("c1", "Correction while running")?;
    x.wait("steer exposed", Duration::from_secs(5), |o| {
        o.originals
            .iter()
            .any(|v| v.id == steer && v.attempts.iter().any(|a| a.via == AttemptVia::Steer))
    })?;
    x.idle(200)?;
    x.restart()?;
    x.wait_outcome(&first, "settled")?;
    x.wait("steer known", Duration::from_secs(10), |o| {
        let of = o.originals.iter().find(|v| v.id == steer);
        of.is_some_and(|v| v.attempts[0].state != AttemptState::ExposedUnconfirmed)
    })?;
    let o = x.original(&steer);
    ensure!(
        o.attempts.len() == 1,
        "steer duplicated: {} attempts",
        o.attempts.len()
    );
    let told = x.obs().deliveries;
    let told = told
        .iter()
        .filter(|d| d.kind == DeliveryKind::Notice && d.covers.contains(&steer));
    let found = (
        o.attempts[0].state,
        o.outcome.as_str(),
        o.answers,
        told.count(),
    );
    // Only an answer that names the attempt proves it: an adapter whose own
    // record has none leaves the steer uncertain, and it is told.
    ensure!(
        found == (AttemptState::Incorporated, "settled", 1, 0)
            || found == (AttemptState::Unknown, "uncertain", 0, 1),
        "{found:?}"
    );
    let told = x.obs().deliveries;
    let mut told = told.iter().filter(|d| d.kind == DeliveryKind::Notice);
    ensure!(
        told.all(|d| d.text.contains("Correction while running")),
        "not told with its text"
    );
    Ok(())
}

/// The same text sent twice: native evidence of the first never confirms the
/// second, which the harness lost (review M3-2).
fn lost_steer_identical(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    if p == "steer-declines" {
        return Ok(());
    }
    let mut x = Ctx::new(a, p, c.clone(), |config| config.turn_deadline_ms = 6_000)?;
    let first = x.say("c1", "seguí")?;
    x.wait_outcome(&first, "settled")?;
    let hold = x.say("c1", "Holding [fixture:hold,steer_drop]")?;
    x.wait("turn running", Duration::from_secs(5), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })?;
    let again = x.say("c1", "seguí")?;
    x.wait("steer exposed", Duration::from_secs(5), |o| {
        o.originals
            .iter()
            .any(|v| v.id == again && v.attempts.iter().any(|a| a.via == AttemptVia::Steer))
    })?;
    x.idle(200)?;
    x.restart()?;
    x.wait_outcome(&hold, "settled")?;
    x.idle(800)?;
    let o = x.original(&again);
    let steer = o
        .attempts
        .iter()
        .find(|a| a.via == AttemptVia::Steer)
        .ok_or("no steer attempt")?;
    ensure!(
        steer.state != AttemptState::Incorporated,
        "a lost steer was credited from another prompt with the same text: {:?}",
        o.attempts
    );
    Ok(())
}

fn interrupt_one(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let one = x.say("c1", "Long one [fixture:hold]")?;
    let two = x.say("c2", "Long two [fixture:slow=1500]")?;
    x.wait("both running", Duration::from_secs(5), |o| {
        o.turns.iter().filter(|t| t.state == "running").count() == 2
    })?;
    x.core()
        .stop(
            Timestamp::now(),
            &ConversationId::new("c1"),
            &Author::Human {
                id: HumanId::new(HUMAN),
            },
        )
        .map_err(|e| e.to_string())?;
    x.apply();
    x.wait_outcome(&one, "interrupted")?;
    let o = x.obs();
    let t2 = o
        .turns
        .iter()
        .find(|t| t.originals.contains(&two))
        .ok_or("turn two")?;
    ensure!(
        matches!(t2.result, None | Some(TurnResult::Completed { .. })),
        "the other conversation's turn was touched: {:?}",
        t2.result
    );
    // Once the harness says that nothing else runs either (1.15).
    x.wait(
        "human not shown the stop",
        Duration::from_secs(5),
        |o: &Observation| {
            let mut told = o.deliveries.iter();
            told.any(|d| d.kind == DeliveryKind::Notice && d.text.starts_with("Stopped"))
        },
    )?;
    if c.interrupt == Some(InterruptSupport::EndWorker) {
        let t1 = o
            .turns
            .iter()
            .find(|t| t.originals.contains(&one))
            .ok_or("turn one")?;
        ensure!(
            matches!(t1.result, Some(TurnResult::Interrupted { .. })),
            "equivalent interrupt did not write interrupted"
        );
    }
    x.wait_outcome(&two, "settled")?;
    let held = x.say("c1", "While stopped")?;
    x.idle(400)?;
    ensure!(x.original(&held).outcome == "held", "served while stopped");
    x.core()
        .resume(Timestamp::now(), &ConversationId::new("c1"))
        .map_err(|e| e.to_string())?;
    x.apply();
    x.wait_outcome(&held, "settled")?;
    Ok(())
}

/// Contract 1.11: a person's message during a turn ends it at rest, never
/// while a tool runs, and runs next with the framing.
fn steer_by_rest(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let framed = |o: &Observation| {
        answers(o, "c1", DeliveryKind::Answer)
            .iter()
            .any(|t| t.contains(DURING_TURN))
    };
    // A tool runs for 1.5 s: the stop waits for its end, so the turn is not
    // cut. (The reference fixture runs no tool and is always at rest.)
    let tool = x.say("c1", "Long one [fixture:long_tool,slow=1500]")?;
    x.wait("running", Duration::from_secs(5), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })?;
    x.idle(400)?;
    let during = x.say("c1", "Meanwhile")?;
    x.wait_outcome(&during, "settled")?;
    let o = x.obs();
    ensure!(
        framed(&o),
        "the message ran without the framing: {:?}",
        answers(&o, "c1", DeliveryKind::Answer)
    );
    let first = x.original(&tool).outcome;
    if p == "rest" {
        ensure!(
            first == "interrupted",
            "the turn at rest was not stopped: {first}"
        );
    } else {
        ensure!(first == "settled", "the running tool was cut: {first}");
    }
    // At rest (no tool): it is stopped, and the message runs at once.
    let hold = x.say("c1", "Hold [fixture:hold]")?;
    x.wait("holding", Duration::from_secs(5), |o| {
        o.turns
            .iter()
            .any(|t| t.state == "running" && t.originals.contains(&hold))
    })?;
    x.idle(300)?;
    let now = x.say("c1", "Now")?;
    x.wait_outcome(&now, "settled")?;
    ensure!(
        x.original(&hold).outcome == "interrupted",
        "the held turn was not stopped at rest: {}",
        x.original(&hold).outcome
    );
    Ok(())
}

fn relocate(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let c1 = ConversationId::new("c1");
    let (home, silent, refused, moved) = (
        x.workspace("c1"),
        x.workspace("moved#silent"),
        x.workspace("refused#fail"),
        x.workspace("moved"),
    );
    x.core()
        .relocate(Timestamp::now(), &c1, silent)
        .map_err(|e| e.to_string())?;
    x.apply();
    x.idle(500)?;
    let v = x
        .obs()
        .conversations
        .into_iter()
        .find(|c| c.id == c1)
        .ok_or("c1")?;
    ensure!(
        v.workspace == home,
        "settled without confirmation: {}",
        v.workspace
    );
    x.core()
        .relocate(Timestamp::now(), &c1, refused)
        .map_err(|e| e.to_string())?;
    x.apply();
    // Each move may restart the harness in the new workspace and, unless
    // confirmed, again in the old one: the unanswered move above holds its
    // confirmation window first. Generous bounds for a loaded runner; what
    // is waited for is the adapter's answer, never a settlement by time.
    x.wait("the refusal answered", Duration::from_secs(30), |o| {
        o.conversations
            .iter()
            .any(|c| c.id == c1 && c.relocating_to.is_none())
    })?;
    let v = x
        .obs()
        .conversations
        .into_iter()
        .find(|c| c.id == c1)
        .ok_or("c1")?;
    ensure!(v.workspace == home, "settled on failure: {}", v.workspace);
    x.core()
        .relocate(Timestamp::now(), &c1, moved.clone())
        .map_err(|e| e.to_string())?;
    x.apply();
    x.wait("relocated", Duration::from_secs(30), |o| {
        o.conversations
            .iter()
            .any(|c| c.id.as_str() == "c1" && c.workspace == moved && c.relocating_to.is_none())
    })?;
    Ok(())
}

fn controller_outside_turn(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let c1 = ConversationId::new("c1");
    let token = x.core().controller_token(&c1).ok_or("token")?;
    let r = x
        .core()
        .controller(
            Timestamp::now(),
            &token,
            ControllerOp::GoalSet {
                objective: "Outside a turn".into(),
            },
        )
        .map_err(|e| e.to_string())?;
    ensure!(
        matches!(r, ControllerReply::Ok { goal: Some(_), .. }),
        "{r:?}"
    );
    let r = x
        .core()
        .controller(Timestamp::now(), &token, ControllerOp::GoalGet)
        .map_err(|e| e.to_string())?;
    ensure!(
        matches!(&r, ControllerReply::Ok { goal: Some(g), .. } if g.objective == "Outside a turn"),
        "{r:?}"
    );
    // Scope: an arbiter cannot set a goal or forward.
    let arb = x
        .core()
        .controller_token(&ConversationId::new("arbiter"))
        .ok_or("token")?;
    let r = x
        .core()
        .controller(
            Timestamp::now(),
            &arb,
            ControllerOp::GoalSet {
                objective: "no".into(),
            },
        )
        .map_err(|e| e.to_string())?;
    ensure!(
        r == ControllerReply::Refused {
            reason: ControllerRefusal::OutOfScope
        },
        "arbiter set a goal: {r:?}"
    );
    Ok(())
}

fn stale_capability(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let c1 = ConversationId::new("c1");
    let old = x.core().controller_token(&c1).ok_or("token")?;
    x.core()
        .select_harness(
            Timestamp::now(),
            &c1,
            HarnessName::new("reference-b"),
            Some(Author::Human {
                id: HumanId::new(HUMAN),
            }),
            None,
        )
        .map_err(|e| e.to_string())?;
    x.apply();
    let r = x
        .core()
        .controller(Timestamp::now(), &old, ControllerOp::GoalGet)
        .map_err(|e| e.to_string())?;
    ensure!(
        r == ControllerReply::Refused {
            reason: ControllerRefusal::StaleCapability
        },
        "{r:?}"
    );
    let new = x.core().controller_token(&c1).ok_or("token")?;
    let r = x
        .core()
        .controller(Timestamp::now(), &new, ControllerOp::GoalGet)
        .map_err(|e| e.to_string())?;
    ensure!(matches!(r, ControllerReply::Ok { .. }), "{r:?}");
    x.wait("new session open", Duration::from_secs(5), |o| {
        o.conversations.iter().any(|c| {
            c.id.as_str() == "c1" && c.session_state == "open" && c.native_session.is_some()
        })
    })?;
    let id = x.say("c1", "On the new session")?;
    x.wait_outcome(&id, "settled")?;
    Ok(())
}

fn refusals(x: &mut Ctx, reason: &str) -> Result<usize, String> {
    let events = x
        .core()
        .store()
        .events_after(0, 100_000)
        .map_err(|e| e.to_string())?;
    Ok(events
        .iter()
        .filter(|(_, e)| matches!(&e.kind, daimon_core::events::EventKind::ContinuationDecided { decision, .. } if decision == reason))
        .count())
}

fn continuation_turns(o: &Observation, conv: &str) -> usize {
    o.turns
        .iter()
        .filter(|t| t.continuation && t.conversation.as_str() == conv)
        .count()
}

/// Continuations that make progress go on past any fixed count; the goal is
/// completed only by the session's explicit decision (review M3-1).
fn goal_continues(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say(
        "c1",
        "Start a goal [fixture:goal=Draft five sections,finish_after=5]",
    )?;
    x.wait_outcome(&id, "settled")?;
    x.wait(
        "goal completed by the session",
        Duration::from_secs(15),
        |o| o.goals.iter().any(|g| g.status == GoalStatus::Complete),
    )?;
    x.idle(300)?;
    let o = x.obs();
    let n = continuation_turns(&o, "c1");
    ensure!(n >= 5, "{n} continuations: progress was braked");
    ensure!(
        o.goals.iter().all(|g| g.braked.is_none()),
        "a progressing goal was braked"
    );
    let shown = answers(&o, "c1", DeliveryKind::Answer)
        .iter()
        .filter(|t| t.contains("Continuing goal"))
        .count();
    ensure!(shown == n, "continuations shown {shown} of {n}");
    Ok(())
}

/// The adapter says whether a tool ran (#1636): a goal whose continuations
/// run one goes on, even with the same answer each time, and one whose
/// continuations only talk is paused after five.
fn goal_idle(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    x.say(
        "c1",
        "Start a goal [fixture:goal=Watch the build,repeat_continuations,tool_steps,finish_after=8]",
    )?;
    x.wait("working goal completed", Duration::from_secs(20), |o| {
        o.goals.iter().any(|g| g.status == GoalStatus::Complete)
    })?;
    let o = x.obs();
    let n = continuation_turns(&o, "c1");
    ensure!(n >= 8, "{n} continuations: work was braked");
    ensure!(
        o.conversations.iter().all(|v| v.loop_paused.is_none()),
        "a working goal was paused"
    );

    let mut x = ctx(a, p, c)?;
    x.say("c1", "Start a goal [fixture:goal=Think about it]")?;
    x.wait("idle goal paused", Duration::from_secs(20), |o| {
        o.conversations.iter().any(|v| v.loop_paused.is_some())
    })?;
    let n = continuation_turns(&x.obs(), "c1");
    ensure!(
        n == 5,
        "{n} idle continuations before the pause (expected 5)"
    );
    Ok(())
}

/// The same answer each time with no tool run is idle like any other: the
/// goal is paused after five, stays as it was, not complete, and goes on after
/// a human message.
fn goal_brakes(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say(
        "c1",
        "Start a goal [fixture:goal=Polish the intro,repeat_continuations]",
    )?;
    x.wait_outcome(&id, "settled")?;
    x.wait("brake recorded", Duration::from_secs(10), |o| {
        o.goals.iter().any(|g| g.braked.is_some())
    })?;
    let n = continuation_turns(&x.obs(), "c1");
    x.idle(1_000)?;
    let o = x.obs();
    let goal = o
        .goals
        .iter()
        .find(|g| g.conversation.as_str() == "c1")
        .ok_or("goal")?;
    ensure!(
        goal.status == GoalStatus::Active,
        "the brake changed the goal: {:?}",
        goal.status
    );
    ensure!(
        goal.braked
            .as_ref()
            .is_some_and(|b| b.revision == goal.revision),
        "the brake is not on the current revision"
    );
    ensure!(n == 5, "{n} continuations before the pause (expected five)");
    ensure!(
        continuation_turns(&o, "c1") == n,
        "continued after the brake"
    );
    ensure!(
        o.conversations.iter().any(|v| v.loop_paused.is_some()),
        "the pause is not recorded on the conversation"
    );
    // A human message lifts the pause (#1636): the goal goes on by itself.
    x.say("c1", "Go on")?;
    x.wait("goal continues", Duration::from_secs(10), |o| {
        continuation_turns(o, "c1") > n
    })?;
    Ok(())
}

/// Continuations that say nothing and run no tool are idle too (#1636).
fn goal_empty(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say("c1", "Hello")?;
    x.wait_outcome(&id, "settled")?;
    x.core()
        .set_goal(
            Timestamp::now(),
            &ConversationId::new("c1"),
            "Say nothing [fixture:reply_empty]".into(),
            Author::Human {
                id: HumanId::new(HUMAN),
            },
        )
        .map_err(|e| e.to_string())?;
    x.apply();
    let id = x.say("c1", "Go on")?;
    x.wait_outcome(&id, "settled")?;
    x.wait("brake recorded", Duration::from_secs(10), |o| {
        o.goals.iter().any(|g| g.braked.is_some())
    })?;
    let n = continuation_turns(&x.obs(), "c1");
    ensure!(n == 5, "{n} continuations before the pause (expected five)");
    Ok(())
}

fn hold_suppresses_continuation(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say(
        "c1",
        "Start a goal [fixture:goal=Write the report,hook_delay=500]",
    )?;
    x.wait_outcome(&id, "settled")?;
    x.core()
        .place_hold(
            Timestamp::now(),
            &HoldScope::Conversation {
                id: ConversationId::new("c1"),
            },
            "suite".into(),
            "maintenance".into(),
            5_000,
            false,
        )
        .map_err(|e| e.to_string())?;
    x.apply();
    x.idle(1_200)?;
    let o = x.obs();
    ensure!(continuation_turns(&o, "c1") == 0, "continued under a hold");
    ensure!(
        refusals(&mut x, "Held")? >= 1,
        "the hook never asked: the case proved nothing"
    );
    Ok(())
}

fn stale_or_paused_goal(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say(
        "c1",
        "Start a goal [fixture:goal=Write the report,hook_delay=600]",
    )?;
    x.wait_outcome(&id, "settled")?;
    let human = Author::Human {
        id: HumanId::new(HUMAN),
    };
    let old = x
        .obs()
        .goals
        .iter()
        .find(|g| g.conversation.as_str() == "c1")
        .map(|g| g.revision);
    x.core()
        .set_goal(
            Timestamp::now(),
            &ConversationId::new("c1"),
            "A new definition".into(),
            human.clone(),
        )
        .map_err(|e| e.to_string())?;
    x.apply();
    x.idle(1_000)?;
    let o = x.obs();
    let stale = o
        .turns
        .iter()
        .filter(|t| t.continuation && t.conversation.as_str() == "c1")
        .filter(|t| old.is_some() && t.goal_revision == old)
        .count();
    // A continuation may follow the new revision; none may carry the old one.
    let events = x
        .core()
        .store()
        .events_after(0, 100_000)
        .map_err(|e| e.to_string())?;
    let refused_stale = events.iter().any(|(_, e)| matches!(&e.kind, daimon_core::events::EventKind::ContinuationDecided { decision, .. } if decision == "StaleRevision"));
    // The new revision may go on first (a goal set goes on): then the old
    // hook's request finds the conversation busy, or never comes.
    let new_went_on = o
        .turns
        .iter()
        .any(|t| t.continuation && t.conversation.as_str() == "c1" && t.goal_revision != old);
    ensure!(
        (refused_stale || new_went_on) && stale == 0,
        "a stale continuation was not refused ({stale} continuation turns of the old revision)"
    );
    x.core()
        .pause_goal(Timestamp::now(), &ConversationId::new("c1"), &human)
        .map_err(|e| e.to_string())?;
    x.apply();
    x.wait("no turn running", Duration::from_secs(5), |o| {
        !o.turns.iter().any(|t| t.state == "running")
    })?;
    let before = continuation_turns(&x.obs(), "c1");
    x.idle(1_000)?;
    ensure!(
        continuation_turns(&x.obs(), "c1") == before,
        "continued while paused"
    );
    Ok(())
}

fn human_goes_first(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say(
        "c1",
        "Start a goal [fixture:goal=Keep going,hook_delay=500]",
    )?;
    x.wait_outcome(&id, "settled")?;
    let human = x.say(
        "c1",
        "A human message before the continuation [fixture:slow=600]",
    )?;
    x.wait_outcome(&human, "settled")?;
    let o = x.obs();
    let human_turn = o
        .turns
        .iter()
        .position(|t| t.originals.contains(&human))
        .ok_or("human turn")?;
    let first_cont = o.turns.iter().position(|t| t.continuation);
    ensure!(
        first_cont.is_none_or(|c| c > human_turn),
        "a continuation went before the human original"
    );
    Ok(())
}

/// J5/J7 in one sequence (review B4): the hook is ready to continue, a human
/// correction arrives, the human pauses, the stale continuation arrives
/// late, the core restarts. The pause holds, nothing continues, and the
/// correction gets one answer.
fn j5_j7_sequence(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let c1 = ConversationId::new("c1");
    let human = Author::Human {
        id: HumanId::new(HUMAN),
    };
    let id = x.say(
        "c1",
        "Start a goal [fixture:goal=Finish the chapter,hook_delay=700]",
    )?;
    x.wait_outcome(&id, "settled")?;
    let correction = x.say("c1", "Correction: use the second outline")?;
    x.core()
        .pause_goal(Timestamp::now(), &c1, &human)
        .map_err(|e| e.to_string())?;
    x.apply();
    x.wait_outcome(&correction, "settled")?;
    x.idle(900)?; // the stale continuation arrives
    x.restart()?;
    x.wait("sessions open", Duration::from_secs(10), |o| {
        o.conversations.iter().all(|c| c.session_state == "open")
    })?;
    x.idle(900)?;
    let o = x.obs();
    let goal = o
        .goals
        .iter()
        .find(|g| g.conversation == c1)
        .ok_or("goal")?;
    ensure!(
        goal.status == GoalStatus::Paused,
        "pause did not hold: {:?}",
        goal.status
    );
    ensure!(
        continuation_turns(&o, "c1") == 0,
        "continued {} times",
        continuation_turns(&o, "c1")
    );
    ensure!(
        x.original(&correction).answers == 1,
        "correction answered {} times",
        x.original(&correction).answers
    );
    let refused = refusals(&mut x, "NotActive")? + refusals(&mut x, "StaleRevision")?;
    ensure!(
        refused >= 1,
        "the stale continuation never arrived: the case proved nothing"
    );
    Ok(())
}

fn answer_each_surface(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let first = x.say("c1", "Busy for a while [fixture:slow=600]")?;
    x.wait("turn running", Duration::from_secs(5), |o| {
        o.turns.iter().any(|t| t.state == "running")
    })?;
    let tg = x.say_as(
        "c1",
        "From Telegram [fixture:private=200]",
        Surface::Telegram,
        InputKind::Text,
        Audience::Everyone,
    )?;
    let web = x.say_as(
        "c1",
        "From the web",
        Surface::Web,
        InputKind::Text,
        Audience::Human {
            id: HumanId::new("200"),
        },
    )?;
    // Without a steer, a stop at rest ends the first turn for them (1.11).
    if !c.steer && c.interrupt_at_rest {
        x.wait("the first turn over", Duration::from_secs(10), |o| {
            o.originals
                .iter()
                .any(|x| x.id == first && matches!(x.outcome.as_str(), "settled" | "interrupted"))
        })?;
    } else {
        x.wait_outcome(&first, "settled")?;
    }
    for id in [&tg, &web] {
        x.wait_outcome(id, "settled")?;
    }
    let o = x.obs();
    for (id, surface) in [(&tg, Surface::Telegram), (&web, Surface::Web)] {
        let ds: Vec<_> = o
            .deliveries
            .iter()
            .filter(|d| d.kind == DeliveryKind::Answer && d.covers.contains(id))
            .collect();
        ensure!(!ds.is_empty(), "{id} got no answer");
        ensure!(
            ds.iter().all(|d| d.destination.surface == surface),
            "{id} answered on another surface"
        );
        ensure!(x.original(id).answers == 1, "{id} answered more than once");
    }
    // Audiences: the private part reaches only its human.
    let private_to_everyone = o
        .deliveries
        .iter()
        .any(|d| d.text.contains("Private note") && d.audience == Audience::Everyone);
    ensure!(!private_to_everyone, "a private part was shown to everyone");
    Ok(())
}

fn consultation(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let ask = x.say(
        "c1",
        "Is this fair? [fixture:arbiter=arbiter,consulted_slow=800]",
    )?;
    x.wait("consultation opened", Duration::from_secs(5), |o| {
        !o.consultations.is_empty()
    })?;
    // Only the consulted obligation waits: a correction and another
    // question progress while the arbiter works.
    let correction = x.say("c1", "Correction while waiting")?;
    x.wait_outcome(&correction, "settled")?;
    let o = x.obs();
    ensure!(
        matches!(o.consultations[0].state, ConsultationState::Open),
        "the arbiter returned before the correction was served; the case proved nothing"
    );
    x.wait_outcome(&ask, "settled")?;
    x.idle(300)?;
    let o = x.obs();
    let cons = &o.consultations[0];
    ensure!(
        matches!(cons.state, ConsultationState::Returned { .. }),
        "{:?}",
        cons.state
    );
    ensure!(
        cons.original.as_ref() == Some(&ask),
        "the consultation does not refer to the human original"
    );
    for id in [&ask, &correction] {
        ensure!(
            x.original(id).answers == 1,
            "{id} answered {} times",
            x.original(id).answers
        );
    }
    let finals: Vec<_> = o
        .deliveries
        .iter()
        .filter(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&ask))
        .collect();
    ensure!(
        finals.len() == 1,
        "{} answers to the consulted original",
        finals.len()
    );
    ensure!(
        finals[0].text.contains("conversation:arbiter"),
        "the answer does not carry the arbiter's return: {}",
        finals[0].text
    );
    let arbiter_answers = o
        .turns
        .iter()
        .filter(|t| t.conversation.as_str() == "arbiter" && t.result.is_some())
        .count();
    ensure!(
        arbiter_answers == 1,
        "arbiter answered {arbiter_answers} times"
    );
    Ok(())
}

fn modules_stalled(a: &AdapterSpec, p: &str, caps: &Capabilities) -> Outcome {
    let mut x = Ctx::new(a, p, caps.clone(), |c| c.require_binding = false)?;
    // The identity module verifies once, then stalls (never answers again).
    let e = Embodiment {
        being: "suite-being".into(),
        embodiment: "suite-body".into(),
    };
    x.core()
        .record_binding(Timestamp::now(), &e, true)
        .map_err(|e| e.to_string())?;
    x.apply();
    let id = x.say("c1", "Module stalled")?;
    x.wait_outcome(&id, "settled")?;
    // A refusal fences.
    x.core()
        .record_binding(Timestamp::now(), &e, false)
        .map_err(|e| e.to_string())?;
    x.apply();
    let after = x.say("c1", "After refusal")?;
    x.idle(500)?;
    ensure!(
        x.original(&after).outcome == "queued",
        "served after the identity was refused"
    );
    Ok(())
}

fn environment_and_version(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = Ctx::new(a, p, c.clone(), |c| c.require_conformance = false)?;
    let id = x.say("c1", "Run the hook [fixture:env_probe]")?;
    x.wait_outcome(&id, "settled")?;
    let o = x.obs();
    let text = answers(&o, "c1", DeliveryKind::Answer).join(" ");
    ensure!(
        text.contains("hook ok seat-proxy-placeholder-7"),
        "helper did not get its placeholder: {text}"
    );
    // A harness version change: probe and the profile run before serving.
    std::fs::create_dir_all(x.state_dir()).map_err(|e| e.to_string())?;
    std::fs::write(x.state_dir().join("harness-version"), "fixture-2")
        .map_err(|e| e.to_string())?;
    x.restart()?;
    x.core()
        .record_conformance(Timestamp::now(), "reference", "fixture-1", p)
        .map_err(|e| e.to_string())?;
    x.apply();
    let id = x.say("c1", "After upgrade")?;
    x.wait_outcome(&id, "settled")?;
    let trace = x.host().trace.join("\n");
    let probe = trace
        .find("\"op\":\"probe\"")
        .ok_or("no probe after the version change")?;
    let open = trace.find("\"op\":\"open\"").ok_or("no open")?;
    ensure!(probe < open, "served before the probe");
    Ok(())
}

fn external_writer(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    let id = x.say("c1", "Normal [fixture:external=typed in the console]")?;
    x.wait_outcome(&id, "settled")?;
    x.wait("external original", Duration::from_secs(5), |o| {
        o.originals
            .iter()
            .any(|v| matches!(v.author, Author::ExternalWriter { .. }))
    })?;
    let o = x.obs();
    let ext = o
        .originals
        .iter()
        .find(|v| matches!(v.author, Author::ExternalWriter { .. }))
        .ok_or("external")?;
    ensure!(ext.text == "typed in the console", "{}", ext.text);
    ensure!(
        ext.attempts.is_empty(),
        "the external original was submitted again"
    );
    ensure!(
        o.conversations
            .iter()
            .any(|c| c.id.as_str() == "c1" && c.external_writes),
        "session not marked as externally written"
    );
    Ok(())
}

/// Review M2-4: a worker that opens as another identity serves nothing; its
/// originals stay queued until a worker opens as the right one.
fn identity_mismatch(a: &AdapterSpec, p: &str, c: &Capabilities) -> Outcome {
    let mut x = ctx(a, p, c)?;
    std::fs::create_dir_all(x.state_dir()).map_err(|e| e.to_string())?;
    std::fs::write(
        x.state_dir().join("identity-override"),
        "someone-else@suite-body",
    )
    .map_err(|e| e.to_string())?;
    x.restart()?;
    x.wait("identity refused", Duration::from_secs(10), |o| {
        o.conversations
            .iter()
            .any(|c| c.id.as_str() == "c1" && c.session_state.contains("IdentityMismatch"))
    })?;
    let id = x.say("c1", "Who are you?")?;
    x.idle(500)?;
    ensure!(
        x.original(&id).outcome == "queued",
        "served as another identity"
    );
    ensure!(
        x.exposures(&id) == 0,
        "exposed to a worker with another identity"
    );
    std::fs::remove_file(x.state_dir().join("identity-override")).map_err(|e| e.to_string())?;
    x.restart()?;
    x.wait_outcome(&id, "settled")?;
    Ok(())
}
