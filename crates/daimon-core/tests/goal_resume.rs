//! The core resumes an active goal by itself after a restart: no stop hook
//! outlives the process, so without it the goal would wait for a human. It
//! does so once per idle period, through the same pre-continuation check as
//! a stop hook's request (B4), counted by the loop brake, and never beside a
//! continuation the harness asked for.

mod common;

use std::path::Path;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ContinuationRefusal, ControllerOp,
    ControllerReply, Request, TurnInput, continuation_prompt,
};
use daimon_core::events::EventKind;
use daimon_core::ids::Timestamp;
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{
    DeliveryKind, HoldScope, InterruptCause, RefusalReason, ResultPart, Surface, TurnResult,
};
use daimon_core::{CoreConfig, Store};

const LIMIT: u32 = 3;

fn limited() -> CoreConfig {
    CoreConfig {
        automatic_limit: LIMIT,
        human_goal_limit: LIMIT,
        ..config()
    }
}

/// A goal a human set, after one answered human message, on a stored core.
fn with_goal(path: &Path) -> (Sim, SessionId) {
    with_goal_on(path, limited())
}

fn with_goal_on(path: &Path, config: CoreConfig) -> (Sim, SessionId) {
    let mut s = Sim::with(config, Store::open(path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    (s, sid)
}

/// The core restarts; the session's new worker opens.
fn restart(s: Sim, path: &Path, sid: &SessionId) -> Sim {
    restart_with(s, path, sid, caps())
}

fn restart_with(s: Sim, path: &Path, sid: &SessionId, caps: Capabilities) -> Sim {
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(path, limited(), caps, now);
    s.boot(sid);
    s
}

/// The harness asks to continue the current goal; the turn, or the refusal.
fn ask(s: &mut Sim, sid: &SessionId) -> Result<TurnId, ContinuationRefusal> {
    // A goal made eligible on an idle conversation went on in the core's
    // own turn: that is its continuation.
    if let Some(turn) = s.take_core_continuation(sid) {
        return Ok(turn);
    }
    let goal_revision = s.obs().goals[0].revision;
    s.event(
        sid,
        AdapterEvent::ContinuationRequest {
            request: RequestId::new("r"),
            goal_revision,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Continuation { .. })) {
        Some(Request::Continuation { decision, .. }) => match decision {
            ContinuationDecision::Continue { turn, .. } => Ok(turn),
            ContinuationDecision::Refuse { reason } => Err(reason),
        },
        other => panic!("no decision: {other:?}"),
    }
}

/// The core's own continuation, prepared for the session: its one input.
fn resumed(s: &mut Sim, sid: &SessionId) -> Option<(TurnId, TurnInput)> {
    let (turn, mut inputs) = s.take_prepare(sid)?;
    assert_eq!(inputs.len(), 1, "{inputs:?}");
    Some((turn, inputs.remove(0)))
}

fn continuation(s: &Sim, turn: &TurnId) -> bool {
    s.obs()
        .turns
        .iter()
        .any(|t| &t.id == turn && t.continuation)
}

fn resumes(s: &Sim) -> usize {
    s.obs().turns.iter().filter(|t| t.continuation).count()
}

#[test]
fn an_active_goal_is_resumed_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, input) = resumed(&mut s, &sid).expect("the core resumes the goal");
    assert_eq!(input.text, continuation_prompt("write"));
    assert_eq!(input.text, "Continue working on the goal: write");
    assert_eq!(input.author, "core");
    assert_eq!(input.surface, None);
    assert!(continuation(&s, &turn));
    // Two phases, as any turn: committed once prepared.
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(
            &sid,
            |r| matches!(r, Request::Commit { turn: t } if t == &turn)
        )
        .is_some()
    );
    s.complete(&sid, &turn, "step");
    // Its text goes to the conversation's home, as a granted continuation's.
    let home = s.obs().deliveries.into_iter().find(|d| d.text == "step");
    let home = home.expect("the answer is delivered");
    assert_eq!(home.kind, DeliveryKind::Answer);
    assert_eq!(home.destination.surface, Surface::Telegram);
    assert_eq!(home.covers.len(), 0, "{:?}", home.covers);
    // Once: what comes after it is the stop hook's.
    s.advance(5_000);
    assert!(s.take_prepare(&sid).is_none());
    assert!(ask(&mut s, &sid).is_ok());
    let events = s.core.store().events_after(0, 10_000).unwrap();
    assert!(
        events.iter().any(|(_, e)| matches!(
            &e.kind,
            EventKind::ContinuationDecided { decision, .. } if decision == "resume"
        )),
        "the decision is recorded"
    );
}

#[test]
fn a_resume_is_stored_like_any_turn() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    // The core restarts again before the harness prepared it: never
    // committed, it is withdrawn, and the goal is resumed again.
    let mut s = restart(s, &path, &sid);
    let withdrawn = s.obs().turns.into_iter().find(|t| t.id == turn).unwrap();
    assert_eq!(withdrawn.state, "withdrawn");
    let (again, _) = resumed(&mut s, &sid).expect("resumed again");
    assert_ne!(again, turn);
    assert!(s.core.indexes_consistent());
}

#[test]
fn a_paused_goal_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
    // Resumed by its human, the goal goes on at once, in the core's own
    // turn: an idle harness has no stop hook left to ask for it.
    let t = s.t();
    s.core.resume_goal(t, &c("c1"), human()).unwrap();
    s.drain();
    let (_, input) = resumed(&mut s, &sid).expect("the human's resume continues it");
    assert!(input.text == continuation_prompt("write"), "{}", input.text);
}

#[test]
fn a_cleared_goal_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s
        .core
        .controller(t, &token, ControllerOp::GoalClear)
        .unwrap();
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.drain();
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
}

#[test]
fn a_braked_goal_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    for i in 0..LIMIT {
        let turn = ask(&mut s, &sid).unwrap();
        s.complete(&sid, &turn, &format!("step {i}"));
    }
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
    let paused = s
        .obs()
        .deliveries
        .iter()
        .filter(|d| d.text.starts_with("Paused: "))
        .count();
    assert_eq!(paused, 1, "told once");
}

/// The resume is a continuation for the loop brake: a restart is no way
/// around it.
#[test]
fn a_resume_counts_for_the_loop_brake() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    for i in 0..LIMIT - 1 {
        s.advance(30_000);
        let turn = ask(&mut s, &sid).unwrap();
        s.complete(&sid, &turn, &format!("step {i}"));
    }
    let mut s = restart(s, &path, &sid);
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "resumed");
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Braked));
    // Nor is a further restart.
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
}

#[test]
fn a_held_goal_is_resumed_only_once_the_hold_is_released() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    let t = s.t();
    let hold = s
        .core
        .place_hold(
            t,
            &HoldScope::Conversation { id: c("c1") },
            "test".into(),
            "maintenance".into(),
            600_000,
            false,
        )
        .unwrap();
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
    s.advance(1_000);
    assert!(resumed(&mut s, &sid).is_none());
    let t = s.t();
    s.core.release_hold(t, &hold).unwrap();
    s.drain();
    assert!(resumed(&mut s, &sid).is_some());
}

#[test]
fn a_stopped_conversation_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_none());
    // The human's Resume resumes the goal the Stop paused: it goes on.
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    s.drain();
    let (_, input) = resumed(&mut s, &sid).expect("the Resume resumes the goal the Stop paused");
    assert!(input.text == continuation_prompt("write"), "{}", input.text);
}

/// A human original pending at the restart goes first; the stop hook at the
/// end of its turn asks for the goal's continuation within the grace, so the
/// core does not.
#[test]
fn a_pending_human_original_goes_first() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.say("c1", "first this");
    s.boot(&sid);
    let (turn, inputs) = s.start(&sid);
    assert!(!continuation(&s, &turn));
    assert_eq!(inputs[0].text, "first this");
    s.complete(&sid, &turn, "done");
    let asked = ask(&mut s, &sid).expect("the stop hook goes on");
    assert!(continuation(&s, &asked));
    s.complete(&sid, &asked, "step");
    s.advance(5_000);
    assert!(
        s.take_prepare(&sid).is_none(),
        "resumed beside the stop hook"
    );
}

/// The stop hook of the new worker asks while the resume runs: refused as
/// busy, never a second turn.
#[test]
fn no_continuation_runs_beside_a_resume() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Busy));
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Busy));
    s.complete(&sid, &turn, "step");
    assert_eq!(resumes(&s), 1);
}

/// A resume the harness refused before any work is tried again later. A
/// continuation its stop hook asked for meanwhile takes its place.
#[test]
fn a_refused_resume_is_tried_again_unless_the_harness_continued() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let refuse = |s: &mut Sim, turn: &TurnId| {
        s.outcome(
            &sid,
            turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
        );
    };
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    assert!(resumed(&mut s, &sid).is_none(), "not at once");
    s.advance(600);
    let (turn, _) = resumed(&mut s, &sid).expect("tried again after the backoff");
    refuse(&mut s, &turn);
    s.advance(600);
    assert!(resumed(&mut s, &sid).is_none(), "each time later");
    // The harness continues by itself before the next try: no resume after.
    let asked = ask(&mut s, &sid).unwrap();
    s.event(
        &sid,
        AdapterEvent::Outcome {
            turn: asked,
            result: TurnResult::Completed {
                parts: vec![ResultPart {
                    text: "went on".into(),
                    audience: None,
                }],
                files: Vec::new(),
            },
            ran_tool: Some(true),
            stopped_early: None,
        },
    );
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none());
}

/// A worker that served and went away on its own took its stop hook with
/// it: the goal is resumed once the next one opened.
#[test]
fn a_goal_is_resumed_after_its_worker_died() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    s.exit(&sid);
    assert!(resumed(&mut s, &sid).is_none(), "not before it opened");
    s.boot(&sid);
    let (turn, input) = resumed(&mut s, &sid).expect("resumed");
    assert_eq!(input.text, continuation_prompt("write"));
    assert!(continuation(&s, &turn));
}

/// A harness with no native goal runs no goal loop: the core starts none.
#[test]
fn a_harness_without_a_native_goal_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let bare = Capabilities {
        native_goal: None,
        ..caps()
    };
    let mut s = restart_with(s, &path, &sid, bare);
    assert!(resumed(&mut s, &sid).is_none());
}

/// Prepared and committed: the resume turn runs.
fn commit(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
    let committed = s.take_request(
        sid,
        |r| matches!(r, Request::Commit { turn: t } if t == turn),
    );
    assert!(committed.is_some(), "committed");
}

fn state_of(s: &Sim, turn: &TurnId) -> String {
    s.obs()
        .turns
        .into_iter()
        .find(|t| &t.id == turn)
        .unwrap()
        .state
}

/// The goal paused between Prepare and Commit: the old prompt is withdrawn,
/// never committed, and the goal is not resumed again.
#[test]
fn a_goal_paused_before_commit_withdraws_the_resume() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    let t = s.t();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_none(),
        "no commit"
    );
    assert_eq!(state_of(&s, &turn), "withdrawn");
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none());
}

/// The goal changed between Prepare and Commit: the prompt of the old
/// objective is withdrawn; what comes next is the human's.
#[test]
fn a_goal_changed_before_commit_withdraws_the_resume() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "rewrite".into(), human())
        .unwrap();
    s.drain();
    s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Commit { .. }))
            .is_none(),
        "no commit"
    );
    assert_eq!(state_of(&s, &turn), "withdrawn");
}

/// A committed resume whose outcome is uncertain waits for a human, as the
/// core says: not after its worker is replaced, nor after a restart.
#[test]
fn an_uncertain_resume_waits_for_a_human() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    commit(&mut s, &sid, &turn);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    let told = s
        .obs()
        .deliveries
        .iter()
        .any(|d| d.text.contains("after your next message"));
    assert!(told, "the core says it waits");
    s.exit(&sid);
    s.boot(&sid);
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none(), "not after a new worker");
    let mut s = restart(s, &path, &sid);
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none(), "not after a restart");
    // A human writes: the conversation goes on.
    s.say("c1", "go on");
    assert!(s.take_prepare(&sid).is_some());
}

/// A resume cut by the quota after work started is kept for
/// reconciliation: the core does not repeat it, even after a restart.
#[test]
fn a_resume_under_reconciliation_is_not_repeated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    commit(&mut s, &sid, &turn);
    s.outcome(
        &sid,
        &turn,
        TurnResult::Interrupted {
            cause: InterruptCause::QuotaAfterWork { observed_spend: 5 },
            parts: Vec::new(),
        },
    );
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none());
    let mut s = restart(s, &path, &sid);
    s.advance(5_000);
    assert!(resumed(&mut s, &sid).is_none(), "not after a restart");
}

/// A resume refused for a quota with a reset is tried again at the reset,
/// not before: neither a restart nor a new worker brings it forward, and
/// no early try counts for the loop brake.
#[test]
fn a_quota_reset_survives_a_restart_and_a_new_worker() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    let reset = s.now + 3_600_000;
    s.outcome(
        &sid,
        &turn,
        TurnResult::RefusedBeforeWork {
            reason: RefusalReason::Quota,
            reset: Some(Timestamp(reset)),
        },
    );
    let before = resumes(&s);
    let mut s = restart(s, &path, &sid);
    s.advance(60_000);
    assert!(
        resumed(&mut s, &sid).is_none(),
        "not before the reset after a restart"
    );
    s.exit(&sid);
    s.boot(&sid);
    s.advance(60_000);
    assert!(resumed(&mut s, &sid).is_none(), "nor after a new worker");
    assert_eq!(resumes(&s), before, "no early try");
    let wait = reset.saturating_sub(s.now) + 1;
    s.advance(wait);
    assert!(resumed(&mut s, &sid).is_some(), "tried again at the reset");
}

// ---- routine attention preserves the goal's wait (#1823, design §10.1) ----

/// The three ways a goal waits after a resume.
#[derive(Clone, Copy, Debug)]
enum Wait {
    /// Its step ended uncertain: it waits for the human.
    Uncertain,
    /// The quota cut it after work: kept for reconciliation.
    QuotaAfterWork,
    /// The provider refused it before work, with a reset an hour away.
    Reset,
}

const WAITS: [Wait; 3] = [Wait::Uncertain, Wait::QuotaAfterWork, Wait::Reset];

/// A goal resumed after a restart whose resume ended in `wait`.
fn waiting(path: &Path, wait: Wait) -> (Sim, SessionId) {
    let (s, sid) = with_goal(path);
    let mut s = restart(s, path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    match wait {
        Wait::Uncertain => {
            commit(&mut s, &sid, &turn);
            s.outcome(&sid, &turn, TurnResult::Uncertain);
        }
        Wait::QuotaAfterWork => {
            commit(&mut s, &sid, &turn);
            s.outcome(
                &sid,
                &turn,
                TurnResult::Interrupted {
                    cause: InterruptCause::QuotaAfterWork { observed_spend: 5 },
                    parts: Vec::new(),
                },
            );
        }
        Wait::Reset => {
            let reset = Timestamp(s.now + 3_600_000);
            s.outcome(
                &sid,
                &turn,
                TurnResult::RefusedBeforeWork {
                    reason: RefusalReason::Quota,
                    reset: Some(reset),
                },
            );
        }
    }
    if !matches!(wait, Wait::Reset) {
        // The worker that left a step uncertain is replaced (as in
        // `an_uncertain_resume_waits_for_a_human`).
        s.exit(&sid);
        s.boot(&sid);
    }
    (s, sid)
}

/// Routine attention arrives and is served as its own turn (not the goal's).
fn routine_turn(s: &mut Sim, sid: &SessionId) {
    s.routine("c1", "[attention] incidents changed");
    let (turn, inputs) = s.start(sid);
    assert!(!continuation(s, &turn), "the attention is its own turn");
    assert_eq!(inputs.len(), 1);
    assert!(inputs[0].text.contains("incidents changed"));
    s.complete(sid, &turn, "noted");
}

/// Routine attention, then a restart: the goal still waits, for every kind
/// of wait (review r2: a completed routine turn hid the wait).
#[test]
fn a_routine_turn_then_a_restart_never_resumes_a_waiting_goal() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        let before = resumes(&s);
        routine_turn(&mut s, &sid);
        s.advance(5_000);
        assert!(resumed(&mut s, &sid).is_none(), "{wait:?}: after the turn");
        let mut s = restart(s, &path, &sid);
        s.advance(60_000);
        assert!(resumed(&mut s, &sid).is_none(), "{wait:?}: after a restart");
        assert_eq!(resumes(&s), before, "{wait:?}: no goal turn");
    }
}

/// Routine attention, then the native stop hook: refused as waiting, for
/// every kind of wait; nothing runs.
#[test]
fn a_routine_turn_then_a_hook_is_refused_as_waiting() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        routine_turn(&mut s, &sid);
        assert_eq!(
            ask(&mut s, &sid),
            Err(ContinuationRefusal::Waiting),
            "{wait:?}"
        );
        let mut s = restart(s, &path, &sid);
        assert_eq!(
            ask(&mut s, &sid),
            Err(ContinuationRefusal::Waiting),
            "{wait:?}: after a restart"
        );
    }
}

/// The wait binds the hook with no routine turn in between too: a human or
/// reconciliation wait, and an explicit future reset.
#[test]
fn a_binding_wait_refuses_the_hook() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        assert_eq!(
            ask(&mut s, &sid),
            Err(ContinuationRefusal::Waiting),
            "{wait:?}"
        );
    }
}

/// A human message still ends every wait, after routine attention too.
#[test]
fn a_human_message_ends_the_wait_after_routine_attention() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        routine_turn(&mut s, &sid);
        s.say("c1", "go on");
        let (turn, inputs) = s.start(&sid);
        assert_eq!(inputs[0].text, "go on", "{wait:?}");
        s.complete(&sid, &turn, "going");
        assert!(ask(&mut s, &sid).is_ok(), "{wait:?}: the goal goes on");
    }
}

/// Evidence behaves as before the class existed: it ends the wait.
#[test]
fn evidence_ends_the_wait_as_before() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        s.module("c1", "CI finished: green");
        let (turn, _) = s.start(&sid);
        s.complete(&sid, &turn, "seen");
        assert!(ask(&mut s, &sid).is_ok(), "{wait:?}");
    }
}

/// The counterpart of the Busy takeover above: two refusals without a
/// reset, then routine attention. The hook does not take over before the
/// backoff (routine work never authorizes an early retry); the core's own
/// retry runs when it is due.
#[test]
fn routine_attention_never_brings_an_automatic_retry_forward() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let refuse = |s: &mut Sim, turn: &TurnId| {
        s.outcome(
            &sid,
            turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
        );
    };
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    s.advance(600);
    let (turn, _) = resumed(&mut s, &sid).expect("tried again after the backoff");
    refuse(&mut s, &turn);
    routine_turn(&mut s, &sid);
    s.advance(10);
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Waiting));
    assert!(resumed(&mut s, &sid).is_none(), "not before the backoff");
    s.advance(5_000);
    assert!(
        resumed(&mut s, &sid).is_some(),
        "the core's retry runs when it is due"
    );
}

/// A reset wait resumes when the reset comes, with routine attention in
/// between and a restart.
#[test]
fn a_reset_wait_resumes_when_due_after_routine_attention() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = waiting(&path, Wait::Reset);
    routine_turn(&mut s, &sid);
    let mut s = restart(s, &path, &sid);
    s.advance(60_000);
    assert!(resumed(&mut s, &sid).is_none(), "not before the reset");
    s.advance(3_600_000);
    assert!(resumed(&mut s, &sid).is_some(), "resumed at the reset");
}

/// A provider's reset moves with the conversation to an engine that is
/// already running (no recovery there): the hook is refused until the
/// reset, and the retry is scheduled on the new engine, running at the
/// reset with no restart and no hook (#1823 review).
#[test]
fn a_reset_wait_moves_to_a_running_engine_and_resumes_there_when_due() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut a, sid) = waiting(&path, Wait::Reset);
    routine_turn(&mut a, &sid);
    let t = a.t();
    a.core
        .hold_for_handover(t, &daimon_core::ids::ConversationId::new("c1"), "test")
        .unwrap();
    let bundle = a.core.export_conversation(&c("c1")).unwrap();

    let mut b = Sim::with(
        CoreConfig {
            id_space: "b".into(),
            ..limited()
        },
        Store::memory().unwrap(),
        caps(),
    );
    b.now = a.now;
    let t = b.t();
    b.core.import_conversation(t, &bundle).unwrap();
    assert!(b.core.verify_conversation(&bundle).unwrap().is_empty());
    let t = a.t();
    a.core.retire_conversation(t, &c("c1"), "moved").unwrap();
    let t = b.t();
    b.core.activate_conversation(t, &c("c1"), "test").unwrap();
    b.drain();
    b.boot(&sid);
    assert_eq!(ask(&mut b, &sid), Err(ContinuationRefusal::Waiting));
    b.advance(60_000);
    assert!(resumed(&mut b, &sid).is_none(), "not before the reset");
    b.advance(3_600_000);
    let (turn, _) = resumed(&mut b, &sid).expect("resumed on the new engine at the reset");
    assert!(continuation(&b, &turn));
}

/// The rollback gate (#1823 review): a binary without the wake class stops
/// at a routine turn and would resume these goals at once, so they are
/// named until the wait no longer sits behind routine attention.
#[test]
fn goals_whose_wait_sits_behind_routine_attention_are_named_for_a_rollback() {
    for wait in WAITS {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = waiting(&path, wait);
        assert!(
            s.core.goals_waiting_behind_routine().is_empty(),
            "{wait:?}: an old binary reads this history the same way"
        );
        routine_turn(&mut s, &sid);
        assert_eq!(
            s.core.goals_waiting_behind_routine(),
            vec![c("c1")],
            "{wait:?}"
        );
        s.say("c1", "go on");
        let (turn, _) = s.start(&sid);
        s.complete(&sid, &turn, "going");
        assert!(
            s.core.goals_waiting_behind_routine().is_empty(),
            "{wait:?}: a human's message ended the wait"
        );
    }
}

/// Review r2 of #1840: routine attention inside a refusal streak. The
/// parent binary stops its scan at the routine turn and counts one refusal
/// (a shorter backoff) where this one counts two: it would resume earlier,
/// so the goal is named, and no longer once this binary's retry is due (the
/// due-time control). With `ROLLBACK_SNAPSHOTS=DIR` the store at the
/// checked instant is copied to `DIR/routine-in-streak.db` (with its
/// simulated time in `.json`) for a run of the previous release's own core.
#[test]
fn a_routine_turn_inside_a_refusal_streak_is_named_for_a_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let refuse = |s: &mut Sim, turn: &TurnId| {
        s.outcome(
            &sid,
            turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
        );
    };
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    routine_turn(&mut s, &sid);
    // After the routine turn's stop hook had its grace (1 s).
    s.advance(1_000);
    let (turn, _) = resumed(&mut s, &sid).expect("tried again after the backoff");
    refuse(&mut s, &turn);
    s.advance(600);
    assert!(
        resumed(&mut s, &sid).is_none(),
        "this binary's backoff runs"
    );
    assert_eq!(
        s.core.goals_waiting_behind_routine(),
        vec![c("c1")],
        "the parent's backoff (one refusal) has already run out"
    );
    // A complete snapshot: the store is closed (its WAL checkpointed)
    // before it is copied, then reopened at the same instant (review r3).
    let now = s.now;
    drop(s);
    let snapshot = dir.path().join("snapshot.db");
    std::fs::copy(&path, &snapshot).unwrap();
    {
        // Its contents: the human's turn, both refusals and the routine turn.
        let check = dir.path().join("check.db");
        std::fs::copy(&snapshot, &check).unwrap();
        let s = Sim::reopen(&check, limited(), caps(), now);
        let obs = s.obs();
        assert_eq!(obs.turns.len(), 4, "{:?}", obs.turns);
        assert_eq!(obs.originals.len(), 2);
        assert_eq!(s.core.goals_waiting_behind_routine(), vec![c("c1")]);
    }
    if let Some(out) = std::env::var_os("ROLLBACK_SNAPSHOTS") {
        let out = Path::new(&out);
        std::fs::create_dir_all(out).unwrap();
        std::fs::copy(&snapshot, out.join("routine-in-streak.db")).unwrap();
        std::fs::write(
            out.join("routine-in-streak.json"),
            format!(r#"{{"now":{now},"session":"{}"}}"#, sid.as_str()),
        )
        .unwrap();
    }
    let mut s = Sim::reopen(&path, limited(), caps(), now);
    s.boot(&sid);
    assert!(
        resumed(&mut s, &sid).is_none(),
        "still within this binary's backoff"
    );
    // The due-time control: once this binary's retry is due, both binaries
    // resume, and the gate names nothing.
    s.advance(1_000);
    assert!(s.core.goals_waiting_behind_routine().is_empty());
    assert!(resumed(&mut s, &sid).is_some(), "resumed when due");
}

/// The gate does not name a goal whose wait both binaries read alike: two
/// refusals in a row with no routine turn between them.
#[test]
fn a_refusal_streak_without_routine_attention_is_not_named() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, sid) = with_goal(&path);
    let refuse = |s: &mut Sim, turn: &TurnId| {
        s.outcome(
            &sid,
            turn,
            TurnResult::RefusedBeforeWork {
                reason: RefusalReason::Busy,
                reset: None,
            },
        );
    };
    let mut s = restart(s, &path, &sid);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    s.advance(600);
    let (turn, _) = resumed(&mut s, &sid).unwrap();
    refuse(&mut s, &turn);
    s.advance(10);
    assert!(s.core.goals_waiting_behind_routine().is_empty());
}

/// Review r3 of #1840: a routine original still queued when the
/// conversation is at rest moves with the store; the parent would take its
/// turn for an ordinary one and end the provider wait it hides. The gate
/// names a goal with a binding wait and routine work not yet run, and
/// nothing once the queue is empty or the wait is due.
#[test]
fn a_queued_routine_original_at_rest_is_named_for_a_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = waiting(&path, Wait::Reset);
    assert!(
        s.core.goals_waiting_behind_routine().is_empty(),
        "empty queue"
    );
    let t = s.t();
    s.core.hold_for_handover(t, &c("c1"), "test").unwrap();
    s.routine("c1", "an incident");
    s.drain();
    let rest = s.core.rest(&c("c1")).unwrap();
    assert!(!rest.running_turn && !rest.in_flight, "{rest:?}");
    assert!(
        s.obs()
            .originals
            .iter()
            .any(|o| o.outcome == "queued" || o.outcome == "held"),
        "the routine original waits in the queue"
    );
    assert_eq!(s.core.goals_waiting_behind_routine(), vec![c("c1")]);
    // The deadline control: once the reset is due, nothing is named.
    s.advance(3_700_000);
    assert!(s.core.goals_waiting_behind_routine().is_empty());
    let _ = sid;
}

fn rest(s: &mut Sim, ms: u64) {
    let (at, until) = (Timestamp(s.now), Timestamp(s.now + ms));
    s.core
        .rest_goal(at, &c("c1"), Some(until), "an update waits".into())
        .unwrap();
}

fn waiting_for(s: &Sim) -> Option<String> {
    s.obs().conversations[0].goal_waiting.clone()
}

/// An update waits for an idle moment of a goal that chains turns: the goal
/// takes no next continuation, the turn that runs is not cut, and it goes on
/// by itself once the rest is over.
#[test]
fn a_resting_goal_takes_no_continuation_and_goes_on_when_the_rest_ends() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid) = with_goal(&dir.path().join("core.db"));
    let turn = ask(&mut s, &sid).expect("the goal continues");
    rest(&mut s, 60_000);
    assert!(
        s.take_request(&sid, |r| matches!(r, Request::Interrupt { .. }))
            .is_none(),
        "what runs is not cut"
    );
    s.complete(&sid, &turn, "step");
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Held));
    assert_eq!(waiting_for(&s).as_deref(), Some("an update waits"));
    // Renewed while the update waits, it still knows what it refused.
    rest(&mut s, 60_000);
    s.advance(50_000);
    assert!(s.take_core_continuation(&sid).is_none(), "it rests");
    s.advance(20_000);
    assert!(
        s.take_core_continuation(&sid).is_some(),
        "it goes on by itself"
    );
    assert_eq!(waiting_for(&s), None);
}

/// A message is served while the goal rests.
#[test]
fn a_resting_goal_holds_no_message() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid) = with_goal(&dir.path().join("core.db"));
    let turn = ask(&mut s, &sid).expect("the goal continues");
    rest(&mut s, 60_000);
    s.complete(&sid, &turn, "step");
    s.say("c1", "and this?");
    s.serve(&sid, "that too");
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Held));
}

/// The restart the rest was for ends it: it is not stored.
#[test]
fn a_rest_ends_with_the_process() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (mut s, sid) = with_goal(&path);
    let turn = ask(&mut s, &sid).expect("the goal continues");
    rest(&mut s, 100_000);
    s.complete(&sid, &turn, "step");
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Held));
    let mut s = restart(s, &path, &sid);
    assert!(resumed(&mut s, &sid).is_some(), "the core resumes the goal");
}

/// A goal at rest that was refused its next continuation.
fn refused_at_rest(path: &Path, config: CoreConfig) -> (Sim, SessionId) {
    let (mut s, sid) = with_goal_on(path, config);
    let turn = ask(&mut s, &sid).expect("the goal continues");
    rest(&mut s, 60_000);
    s.complete(&sid, &turn, "step");
    assert_eq!(ask(&mut s, &sid), Err(ContinuationRefusal::Held));
    (s, sid)
}

/// The write that would end the rest at its time fails: the refused
/// continuation is still owed, and the next tick starts it (review of #1888).
#[test]
fn a_failed_write_when_a_rest_expires_loses_no_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid) = refused_at_rest(&dir.path().join("core.db"), limited());
    s.now += 60_001;
    s.core.inject_commit_failures(1);
    assert!(s.core.tick(Timestamp(s.now)).is_err());
    s.drain();
    assert!(s.take_core_continuation(&sid).is_none());
    s.advance(1_000);
    assert!(s.take_core_continuation(&sid).is_some(), "it is lost");
}

/// The same when the rest is ended before its time (its file went).
#[test]
fn a_failed_write_when_a_rest_is_ended_loses_no_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid) = refused_at_rest(&dir.path().join("core.db"), limited());
    let end = |s: &mut Sim| {
        let t = s.t();
        s.core.rest_goal(t, &c("c1"), None, String::new())
    };
    s.core.inject_commit_failures(1);
    assert!(end(&mut s).is_err());
    end(&mut s).unwrap();
    s.drain();
    assert!(s.take_core_continuation(&sid).is_some(), "it is lost");
}

/// A human's voice still being written down when the rest ends goes before
/// the goal: the entry accounts for its journal first (review of #1888).
#[test]
fn a_message_the_entry_holds_goes_before_the_goal_that_rested() {
    let dir = tempfile::tempdir().unwrap();
    let gated = CoreConfig {
        ingress_gate: true,
        ..limited()
    };
    let (mut s, sid) = refused_at_rest(&dir.path().join("core.db"), gated);
    s.advance(60_001);
    assert!(s.take_prepare(&sid).is_none(), "continued past the journal");
    let heard = s.say("c1", "what I said while it rested");
    let (turn, inputs) = s.start(&sid);
    assert_eq!(
        inputs.iter().map(|i| &i.original).collect::<Vec<_>>(),
        [&heard]
    );
    s.complete(&sid, &turn, "answered");
    assert!(s.take_prepare(&sid).is_none(), "before the account");
    let t = s.t();
    s.core.ingress_accounted(t, &c("c1")).unwrap();
    s.drain();
    assert!(ask(&mut s, &sid).is_ok(), "then the goal goes on");
}
