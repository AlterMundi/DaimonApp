//! A person's goal controls (`/goal`, `/goal pause|resume|clear|OBJECTIVE`)
//! through [`Core::human_goal`]: a paused goal resumed by its human really
//! goes on, on every capability set the production adapters declare (a
//! native goal its adapter holds paused, or a stop hook that asks), on an
//! idle conversation, while a turn runs (once, never twice), in a stopped
//! conversation (after its Resume), and after a restart.

mod common;

use std::path::Path;

use common::{Sim, c, config, human};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ControllerOp, ControllerRefusal,
    ControllerReply, InterruptSupport, NativeGoal, Request, continuation_prompt,
};
use daimon_core::engine::{GoalChange, HumanGoal};
use daimon_core::ids::{RequestId, SessionId};
use daimon_core::model::{Author, GoalStatus};

/// The capabilities the production adapters declare: `held`, a native goal
/// the adapter holds paused (turns start only through the core); `hooked`,
/// a native goal whose stop hook asks for each continuation (two adapters
/// declare exactly this set).
fn family(name: &str) -> Capabilities {
    let pause = name == "held";
    Capabilities {
        resume: true,
        steer: true,
        interrupt: Some(InterruptSupport::Native),
        native_goal: Some(NativeGoal {
            set: true,
            clear: true,
            pause,
        }),
        acceptance_receipt: true,
        work_receipt: true,
        controller_tools: true,
        ..Capabilities::default()
    }
}

const FAMILIES: [&str; 2] = ["held", "hooked"];

/// A conversation that served one message, with a goal its human set and
/// then paused, idle.
fn paused(path: &Path, fam: &str) -> (Sim, SessionId) {
    let mut s = Sim::with(config(), Store::open(path).unwrap(), family(fam));
    let sid = s.conversation("c1", fam);
    s.say("c1", "start");
    s.serve(&sid, "started");
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "write".into(), human())
        .unwrap();
    s.drain();
    let t = s.t();
    let r = s
        .core
        .human_goal(t, &c("c1"), HumanGoal::Pause, human())
        .unwrap();
    assert_eq!(r.change, GoalChange::Paused);
    s.drain();
    // Nothing continues a paused goal.
    s.advance(5_000);
    assert!(s.take_prepare(&sid).is_none(), "{fam}");
    (s, sid)
}

fn resume(s: &mut Sim) -> daimon_core::engine::GoalReport {
    let t = s.t();
    let r = s
        .core
        .human_goal(t, &c("c1"), HumanGoal::Resume, human())
        .unwrap();
    s.drain();
    r
}

/// The core's continuation of the goal, prepared: its one input's text.
fn continued(s: &mut Sim, sid: &SessionId) -> Option<String> {
    let (_, inputs) = s.take_prepare(sid)?;
    assert_eq!(inputs.len(), 1);
    Some(inputs[0].text.clone())
}

fn continuations(s: &Sim) -> usize {
    s.obs().turns.iter().filter(|t| t.continuation).count()
}

#[test]
fn a_resumed_goal_goes_on_on_an_idle_conversation_on_every_family() {
    for fam in FAMILIES {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        let revision = s.obs().goals[0].revision;
        let r = resume(&mut s);
        assert_eq!(r.change, GoalChange::Resumed, "{fam}");
        let goal = r.goal.clone().unwrap();
        assert_eq!(goal.status, GoalStatus::Active);
        assert_eq!(goal.revision, revision + 1);
        assert!(goal.paused_by.is_none());
        assert!(r.goes_on && !r.stopped && !r.running, "{fam}: {r:?}");
        let text = continued(&mut s, &sid).unwrap_or_else(|| panic!("{fam}: not continued"));
        assert!(
            text.starts_with("Continue working on the goal"),
            "{fam}: {text}"
        );
        assert!(
            text.contains("Continue working on the goal: write"),
            "{fam}: {text}"
        );
        // Once.
        s.advance(5_000);
        assert!(s.take_prepare(&sid).is_none(), "{fam}");
        assert_eq!(continuations(&s), 1, "{fam}");
    }
}

#[test]
fn a_goal_resumed_while_a_turn_runs_goes_on_once_after_it() {
    for fam in FAMILIES {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        s.say("c1", "meanwhile");
        let (turn, _) = s.start(&sid);
        let r = resume(&mut s);
        assert_eq!(r.change, GoalChange::Resumed);
        assert!(r.running && r.goes_on, "{fam}: {r:?}");
        // Nothing beside the running turn.
        assert!(s.take_prepare(&sid).is_none(), "{fam}");
        s.complete(&sid, &turn, "done meanwhile");
        // Its stop hook asks right after it: the hook takes the person's
        // resume, and the core starts no continuation of its own.
        let goal_revision = s.obs().goals[0].revision;
        s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request: RequestId::new("r"),
                goal_revision,
            },
        );
        let hook = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }));
        let core = s.take_prepare(&sid);
        let hook_went_on = matches!(
            hook,
            Some(Request::Continuation {
                decision: ContinuationDecision::Continue { .. },
                ..
            })
        );
        assert!(
            hook_went_on && core.is_none(),
            "{fam}: hook {hook:?}, core {core:?}"
        );
        assert_eq!(continuations(&s), 1, "{fam}");
        // Its end brings no second continuation for the same resume.
        let live = s
            .obs()
            .turns
            .into_iter()
            .find(|t| t.continuation)
            .unwrap()
            .id;
        if let Some((turn, _)) = core {
            s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
            let _ = s.take_request(&sid, |r| matches!(r, Request::Commit { .. }));
        }
        s.complete(&sid, &live, "step");
        s.advance(5_000);
        assert!(
            s.take_prepare(&sid).is_none(),
            "{fam}: a second continuation"
        );
        assert_eq!(continuations(&s), 1, "{fam}");
    }
}

#[test]
fn a_goal_resumed_while_a_turn_runs_goes_on_even_if_its_hook_never_asks() {
    for fam in FAMILIES {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        s.say("c1", "meanwhile");
        let (turn, _) = s.start(&sid);
        let r = resume(&mut s);
        assert_eq!(r.change, GoalChange::Resumed);
        assert!(r.running && r.goes_on, "{fam}: {r:?}");
        // Nothing beside the running turn.
        assert!(s.take_prepare(&sid).is_none(), "{fam}");
        s.complete(&sid, &turn, "done meanwhile");
        // The turn's stop hook may still ask within the grace; it never does.
        let grace = config().interrupt_grace_ms;
        s.advance(grace / 2);
        assert!(
            s.take_prepare(&sid).is_none(),
            "{fam}: within the hook's grace"
        );
        s.advance(grace);
        let text = continued(&mut s, &sid).unwrap_or_else(|| panic!("{fam}: not continued"));
        assert!(
            text.starts_with("Continue working on the goal"),
            "{fam}: {text}"
        );
    }
}

#[test]
fn a_goal_resumed_in_a_stopped_conversation_goes_on_after_its_resume() {
    for fam in FAMILIES {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.drain();
        let r = resume(&mut s);
        assert_eq!(r.change, GoalChange::Resumed);
        assert!(r.stopped && r.goes_on, "{fam}: {r:?}");
        s.advance(5_000);
        assert!(s.take_prepare(&sid).is_none(), "{fam}: ran while stopped");
        let t = s.t();
        s.core.resume(t, &c("c1")).unwrap();
        s.drain();
        let text = continued(&mut s, &sid).unwrap_or_else(|| panic!("{fam}: not continued"));
        assert!(
            text.starts_with("Continue working on the goal"),
            "{fam}: {text}"
        );
    }
}

#[test]
fn a_resumed_goal_goes_on_after_a_restart() {
    for fam in FAMILIES {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let (mut s, sid) = paused(&path, fam);
        // Resumed while stopped, so nothing runs before the restart.
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.drain();
        resume(&mut s);
        let now = s.now + 10;
        drop(s);
        let mut s = Sim::reopen(&path, config(), family(fam), now);
        s.boot(&sid);
        assert_eq!(s.core.goal(&c("c1")).unwrap().status, GoalStatus::Active);
        let t = s.t();
        s.core.resume(t, &c("c1")).unwrap();
        s.drain();
        let text = continued(&mut s, &sid).unwrap_or_else(|| panic!("{fam}: not continued"));
        assert!(
            text.starts_with("Continue working on the goal"),
            "{fam}: {text}"
        );
    }
}

#[test]
fn the_answers_say_what_happened() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), family("hooked"));
    let sid = s.conversation("c1", "hooked");
    s.say("c1", "start");
    s.serve(&sid, "started");
    let op = |s: &mut Sim, op| {
        let t = s.t();
        let r = s.core.human_goal(t, &c("c1"), op, human()).unwrap();
        s.drain();
        r
    };
    for o in [
        HumanGoal::Show,
        HumanGoal::Pause,
        HumanGoal::Resume,
        HumanGoal::Clear,
    ] {
        assert_eq!(op(&mut s, o).change, GoalChange::NoGoal);
    }
    assert!(s.obs().goals.is_empty());
    let r = op(&mut s, HumanGoal::Set("write".into()));
    assert_eq!(r.change, GoalChange::Set);
    assert_eq!(r.goal.as_ref().unwrap().updated_by, human());
    // A goal set by its human starts, as the old engine's /goal did (after
    // the grace the stop hook of the turn just served has to ask).
    s.advance(5_000);
    let (turn, inputs) = s.start(&sid);
    assert_eq!(inputs[0].text, continuation_prompt("write"));
    assert_eq!(op(&mut s, HumanGoal::Resume).change, GoalChange::NotPaused);
    s.complete(&sid, &turn, "step");
    assert_eq!(op(&mut s, HumanGoal::Show).change, GoalChange::Shown);
    let r = op(&mut s, HumanGoal::Pause);
    assert_eq!(r.change, GoalChange::Paused);
    assert_eq!(r.goal.as_ref().unwrap().paused_by, Some(human()));
    assert!(!r.goes_on);
    assert_eq!(op(&mut s, HumanGoal::Pause).change, GoalChange::NotActive);
    let r = op(&mut s, HumanGoal::Clear);
    assert_eq!(r.change, GoalChange::Cleared);
    assert_eq!(r.goal.unwrap().status, GoalStatus::Complete);
    assert_eq!(op(&mut s, HumanGoal::Resume).change, GoalChange::NoGoal);
}

/// What somebody else paused becomes the person's when they pause it too, with
/// a revision of its own: whoever paused it first lets go of nothing. Also
/// while the conversation is stopped, whose Resume does not lift it.
#[test]
fn a_persons_pause_takes_over_the_one_of_somebody_else() {
    for (fam, stopped) in FAMILIES.into_iter().flat_map(|f| [(f, false), (f, true)]) {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        resume(&mut s);
        s.serve(&sid, "one step");
        let operator = Author::Module {
            name: "operator".into(),
        };
        let t = s.t();
        s.core.pause_goal(t, &c("c1"), &operator).unwrap();
        s.drain();
        let theirs = s.core.goal(&c("c1")).unwrap().revision;
        if stopped {
            let t = s.t();
            s.core.stop(t, &c("c1"), &human()).unwrap();
            s.drain();
        }
        let pause = |s: &mut Sim| {
            let t = s.t();
            let r = s.core.human_goal(t, &c("c1"), HumanGoal::Pause, human());
            s.drain();
            r.unwrap()
        };
        let r = pause(&mut s);
        assert_eq!(r.change, GoalChange::Paused, "{fam} {stopped}");
        let g = r.goal.unwrap();
        assert_eq!(g.paused_by, Some(human()), "{fam} {stopped}");
        assert!(g.revision > theirs, "{fam} {stopped}");
        assert_eq!(pause(&mut s).change, GoalChange::NotActive);
        if stopped {
            let t = s.t();
            s.core.resume(t, &c("c1")).unwrap();
            s.drain();
        }
        s.advance(5_000);
        assert!(s.take_prepare(&sid).is_none(), "{fam} {stopped}");
        let g = s.core.goal(&c("c1")).unwrap();
        assert_eq!(g.status, GoalStatus::Paused, "{fam} {stopped}");
    }
}

fn session(s: &mut Sim, op: ControllerOp) -> ControllerReply {
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    let reply = s.core.controller(t, &token, op).unwrap();
    s.drain();
    reply
}

fn shown(s: &Sim, what: &str) -> usize {
    s.obs()
        .deliveries
        .iter()
        .filter(|d| d.text.starts_with(&format!("The session {what} the goal")))
        .count()
}

/// The session manages its own goal with full independence, whatever its
/// state and whoever paused it (Nicolás, 2026-12-22): each change records the
/// conversation as its author and is shown to the human once.
#[test]
fn the_session_manages_its_own_goal_whoever_paused_it() {
    for fam in FAMILIES {
        let dir = tempfile::tempdir().unwrap();
        // Paused by the human.
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        let reply = session(&mut s, ControllerOp::GoalResume);
        assert!(
            matches!(reply, ControllerReply::Ok { .. }),
            "{fam}: {reply:?}"
        );
        let g = s.core.goal(&c("c1")).unwrap().clone();
        assert_eq!(g.status, GoalStatus::Active);
        assert_eq!(g.updated_by, Author::Conversation { id: c("c1") });
        assert_eq!(shown(&s, "resumed"), 1, "{fam}");
        // It goes on, on an idle conversation.
        let text = continued(&mut s, &sid).unwrap_or_else(|| panic!("{fam}: not continued"));
        assert!(
            text.starts_with("Continue working on the goal"),
            "{fam}: {text}"
        );
        let turn = s
            .obs()
            .turns
            .iter()
            .rev()
            .find(|t| t.continuation)
            .map(|t| t.id.clone())
            .unwrap();
        s.event(&sid, AdapterEvent::Prepared { turn: turn.clone() });
        let _ = s.take_request(&sid, |r| matches!(r, Request::Commit { .. }));
        s.complete(&sid, &turn, "step");
        // Pause, then clear while paused; then set again.
        let reply = session(&mut s, ControllerOp::GoalPause);
        assert!(
            matches!(reply, ControllerReply::Ok { .. }),
            "{fam}: {reply:?}"
        );
        assert_eq!(s.core.goal(&c("c1")).unwrap().status, GoalStatus::Paused);
        assert_eq!(shown(&s, "paused"), 1);
        let reply = session(&mut s, ControllerOp::GoalClear);
        assert!(
            matches!(reply, ControllerReply::Ok { .. }),
            "{fam}: {reply:?}"
        );
        assert_eq!(s.core.goal(&c("c1")).unwrap().status, GoalStatus::Complete);
        assert_eq!(shown(&s, "cleared"), 1);
    }
}

/// A goal the session sets while it is paused (by the human) is active and
/// really continues on an idle conversation, a held native goal included.
#[test]
fn a_paused_goal_the_session_replaces_goes_on_when_idle() {
    for fam in FAMILIES {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        let reply = session(
            &mut s,
            ControllerOp::GoalSet {
                objective: "write more".into(),
            },
        );
        assert!(
            matches!(reply, ControllerReply::Ok { .. }),
            "{fam}: {reply:?}"
        );
        let g = s.core.goal(&c("c1")).unwrap().clone();
        assert_eq!(
            (g.status, g.objective.as_str()),
            (GoalStatus::Active, "write more")
        );
        assert_eq!(g.updated_by, Author::Conversation { id: c("c1") });
        assert_eq!(shown(&s, "set"), 1, "{fam}");
        let text = continued(&mut s, &sid).unwrap_or_else(|| panic!("{fam}: not continued"));
        assert!(
            text.contains("Continue working on the goal: write more"),
            "{fam}: {text}"
        );
        s.advance(5_000);
        assert!(s.take_prepare(&sid).is_none(), "{fam}: once");
    }
}

/// A human Stop of the conversation still holds: the session changes
/// nothing until the human resumes it.
#[test]
fn a_stop_still_holds_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _sid) = paused(&dir.path().join("core.db"), "held");
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    for op in [ControllerOp::GoalResume, ControllerOp::GoalClear] {
        assert_eq!(
            session(&mut s, op),
            ControllerReply::Refused {
                reason: ControllerRefusal::Paused
            }
        );
    }
    assert_eq!(s.core.goal(&c("c1")).unwrap().status, GoalStatus::Paused);
}

/// The conversation's Resume resumes the goal its Stop paused; a goal paused
/// before the Stop stays paused.
#[test]
fn the_resume_lifts_what_the_stop_paused_and_only_that() {
    for paused_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), family("held"));
        let sid = s.conversation("c1", "held");
        s.say("c1", "start");
        s.serve(&sid, "started");
        let t = s.t();
        s.core
            .set_goal(t, &c("c1"), "write".into(), human())
            .unwrap();
        s.drain();
        if paused_first {
            let t = s.t();
            s.core.pause_goal(t, &c("c1"), &human()).unwrap();
            s.drain();
        }
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.drain();
        let t = s.t();
        s.core.resume(t, &c("c1")).unwrap();
        s.drain();
        let status = s.core.goal(&c("c1")).unwrap().status;
        if paused_first {
            assert_eq!(status, GoalStatus::Paused);
            s.advance(5_000);
            assert!(s.take_prepare(&sid).is_none());
        } else {
            assert_eq!(status, GoalStatus::Active);
            // The stop hook of the turn just served may still ask: the core
            // waits its grace, then goes on itself.
            s.advance(5_000);
            let text = continued(&mut s, &sid).expect("the goal goes on");
            assert!(text.starts_with("Continue working on the goal"), "{text}");
        }
    }
}

// ---- SabioAstra's probes of #1881 (a864d500), kept as tests ----

/// Probe of finding 2: the human pauses the goal while the conversation is
/// stopped. That pause is theirs: the conversation's Resume lets the
/// conversation run but not this goal, until it is resumed by itself.
#[test]
fn a_pause_during_a_stop_outlives_the_resume() {
    for fam in FAMILIES {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.db");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), family(fam));
        let sid = s.conversation("c1", fam);
        s.say("c1", "start");
        s.serve(&sid, "started");
        let t = s.t();
        s.core
            .set_goal(t, &c("c1"), "write".into(), human())
            .unwrap();
        s.drain();
        // The hook of the turn just served takes the set goal.
        s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request: RequestId::new("r"),
                goal_revision: s.obs().goals[0].revision,
            },
        );
        let _ = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }));
        let live = s
            .obs()
            .turns
            .into_iter()
            .find(|t| t.continuation)
            .unwrap()
            .id;
        s.complete(&sid, &live, "step");
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.drain();
        let t = s.t();
        let r = s
            .core
            .human_goal(t, &c("c1"), HumanGoal::Pause, human())
            .unwrap();
        assert_eq!(r.change, GoalChange::Paused, "{fam}");
        s.drain();
        let t = s.t();
        s.core.resume_as(t, &c("c1"), human()).unwrap();
        s.drain();
        assert!(!s.core.stopped(&c("c1")), "{fam}: the conversation runs");
        assert_eq!(s.core.goal(&c("c1")).unwrap().status, GoalStatus::Paused);
        s.advance(5_000);
        assert!(
            s.take_prepare(&sid).is_none(),
            "{fam}: the goal stays paused"
        );
        // Resumed by itself, it goes on.
        resume(&mut s);
        s.advance(5_000);
        assert!(continued(&mut s, &sid).is_some(), "{fam}");
    }
}

/// Probe of finding 3: a wait the core refuses changes nothing, not even on
/// a paused goal: same revision, status and author, no sync, nothing starts.
#[test]
fn a_refused_wait_changes_nothing() {
    use daimon_core::contract::WaitCondition;
    for fam in FAMILIES {
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        let before = s.core.goal(&c("c1")).unwrap().clone();
        s.sent.clear();
        let reply = session(
            &mut s,
            ControllerOp::GoalWait {
                reason: "the file".into(),
                on: WaitCondition::File {
                    path: "relative/file".into(),
                },
                deadline_ms: None,
                every_ms: None,
            },
        );
        assert!(
            matches!(reply, ControllerReply::Refused { .. }),
            "{fam}: {reply:?}"
        );
        let after = s.core.goal(&c("c1")).unwrap().clone();
        assert_eq!(after, before, "{fam}");
        assert!(
            !s.sent
                .iter()
                .any(|(_, r)| matches!(r, Request::GoalSync { .. })),
            "{fam}: no sync"
        );
        s.advance(5_000);
        assert!(s.take_prepare(&sid).is_none(), "{fam}");
    }
}

/// Probe of finding 4 (second half): the session resumes or replaces its
/// goal from inside an ordinary turn whose stop hook then never asks: the
/// goal goes on exactly once after that turn, on every capability set.
#[test]
fn a_session_change_in_a_turn_goes_on_once_without_its_hook() {
    for which in ["resume", "set"] {
        for fam in FAMILIES {
            let dir = tempfile::tempdir().unwrap();
            let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
            s.say("c1", "meanwhile");
            let (turn, _) = s.start(&sid);
            let op = match which {
                "resume" => ControllerOp::GoalResume,
                _ => ControllerOp::GoalSet {
                    objective: "write more".into(),
                },
            };
            s.event(
                &sid,
                AdapterEvent::ControllerCall {
                    call: RequestId::new("k"),
                    turn: Some(turn.clone()),
                    op,
                },
            );
            let reply = s.take_request(&sid, |r| matches!(r, Request::Controller { .. }));
            assert!(
                matches!(
                    reply,
                    Some(Request::Controller {
                        reply: ControllerReply::Ok { .. },
                        ..
                    })
                ),
                "{which} {fam}: {reply:?}"
            );
            assert!(
                s.take_prepare(&sid).is_none(),
                "{which} {fam}: beside the turn"
            );
            s.complete(&sid, &turn, "done meanwhile");
            s.advance(5_000);
            assert!(
                continued(&mut s, &sid).is_some(),
                "{which} {fam}: not continued"
            );
            s.advance(60_000);
            assert!(s.take_prepare(&sid).is_none(), "{which} {fam}: twice");
            assert_eq!(continuations(&s), 1, "{which} {fam}");
        }
    }
}

// ---- the property over goal transitions ----

/// One goal operation, by the human or by the session.
#[derive(Debug, Clone)]
enum GoalOp {
    HumanSet,
    HumanPause,
    HumanResume,
    HumanClear,
    SessionSet,
    SessionPause,
    SessionResume,
    SessionClear,
}

fn goal_op() -> impl proptest::strategy::Strategy<Value = GoalOp> {
    use proptest::prelude::*;
    prop_oneof![
        Just(GoalOp::HumanSet),
        Just(GoalOp::HumanPause),
        Just(GoalOp::HumanResume),
        Just(GoalOp::HumanClear),
        Just(GoalOp::SessionSet),
        Just(GoalOp::SessionPause),
        Just(GoalOp::SessionResume),
        Just(GoalOp::SessionClear),
    ]
}

fn apply(s: &mut Sim, op: &GoalOp, n: usize) {
    let human_op = |s: &mut Sim, op| {
        let t = s.t();
        s.core.human_goal(t, &c("c1"), op, human()).unwrap();
        s.drain();
    };
    match op {
        GoalOp::HumanSet => human_op(s, HumanGoal::Set(format!("objective {n}"))),
        GoalOp::HumanPause => human_op(s, HumanGoal::Pause),
        GoalOp::HumanResume => human_op(s, HumanGoal::Resume),
        GoalOp::HumanClear => human_op(s, HumanGoal::Clear),
        GoalOp::SessionSet => {
            session(
                s,
                ControllerOp::GoalSet {
                    objective: format!("own objective {n}"),
                },
            );
        }
        GoalOp::SessionPause => {
            session(s, ControllerOp::GoalPause);
        }
        GoalOp::SessionResume => {
            session(s, ControllerOp::GoalResume);
        }
        GoalOp::SessionClear => {
            session(s, ControllerOp::GoalClear);
        }
    }
}

/// What the goal is owed once the conversation is idle: one continuation
/// when it is active, none otherwise.
fn owed(s: &Sim) -> usize {
    usize::from(
        s.core
            .goal(&c("c1"))
            .is_some_and(|g| g.status == GoalStatus::Active),
    )
}

/// After the ops, the conversation idle and the hook silent: exactly what
/// is owed starts, and nothing more after it.
fn settle_and_count(s: &mut Sim, sid: &SessionId) -> usize {
    s.advance(5_000);
    let mut started = 0;
    while let Some(turn) = s.take_core_continuation(sid) {
        started += 1;
        s.complete(sid, &turn, "step");
        s.advance(60_000);
    }
    started
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

    /// Any sequence of human and session operations during an ordinary turn
    /// whose stop hook never asks: once the turn ended, an active goal gets
    /// exactly one continuation, a paused or cleared one none.
    #[test]
    fn any_goal_operations_during_a_turn_leave_one_continuation_if_active(
        ops in proptest::collection::vec(goal_op(), 0..8),
        held in proptest::bool::ANY,
    ) {
        let fam = if held { "held" } else { "hooked" };
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        s.say("c1", "meanwhile");
        let (turn, _) = s.start(&sid);
        for (n, op) in ops.iter().enumerate() {
            apply(&mut s, op, n);
        }
        proptest::prop_assert!(s.take_prepare(&sid).is_none(), "beside the turn");
        s.complete(&sid, &turn, "done meanwhile");
        let want = owed(&s);
        proptest::prop_assert_eq!(settle_and_count(&mut s, &sid), want, "{:?}", ops);
    }

    /// The same while the conversation is stopped, then resumed by its
    /// human: nothing starts while stopped; after the Resume, an active goal
    /// gets exactly one continuation, a paused or cleared one none.
    #[test]
    fn any_goal_operations_during_a_stop_leave_one_continuation_if_active(
        ops in proptest::collection::vec(goal_op(), 0..8),
        active_at_stop in proptest::bool::ANY,
        held in proptest::bool::ANY,
    ) {
        let fam = if held { "held" } else { "hooked" };
        let dir = tempfile::tempdir().unwrap();
        let (mut s, sid) = paused(&dir.path().join("core.db"), fam);
        if active_at_stop {
            resume(&mut s);
            s.advance(5_000);
            if let Some(turn) = s.take_core_continuation(&sid) {
                s.complete(&sid, &turn, "step");
            }
        }
        let t = s.t();
        s.core.stop(t, &c("c1"), &human()).unwrap();
        s.drain();
        for (n, op) in ops.iter().enumerate() {
            apply(&mut s, op, n);
        }
        s.advance(60_000);
        proptest::prop_assert!(s.take_prepare(&sid).is_none(), "while stopped");
        let t = s.t();
        s.core.resume_as(t, &c("c1"), human()).unwrap();
        s.drain();
        let want = owed(&s);
        proptest::prop_assert_eq!(settle_and_count(&mut s, &sid), want, "{:?}", ops);
    }
}

/// Every Stop, Resume and goal change says in its own event who gave it, also
/// once the stop or the goal it changed is gone, and what the door said of
/// them. An event of an earlier release still reads.
#[test]
fn a_stop_a_resume_and_a_goal_change_name_who_gave_them() {
    use daimon_core::events::EventKind;
    use daimon_core::model::AuthorEvidence::{Carried, Presumed};
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _) = paused(&dir.path().join("core.sqlite"), "held");
    let other = Author::Human {
        id: daimon_core::ids::HumanId::new("other"),
    };
    let after = s.core.store().outbox_bounds().unwrap().1;
    let c1 = c("c1");
    let t = s.t();
    (s.core.stop_from(t, &c1, &other, Some(Carried))).unwrap();
    s.drain();
    let t = s.t();
    s.core.resume_as(t, &c1, human()).unwrap();
    let t = s.t();
    (s.core.stop_from(t, &c1, &human(), Some(Presumed))).unwrap();
    s.drain();
    // An operator's resume, whose actor the core does not know.
    let t = s.t();
    s.core.resume(t, &c1).unwrap();
    resume(&mut s);
    let t = s.t();
    s.core.pause_goal(t, &c1, &other).unwrap();
    let t = s.t();
    (s.core.human_goal(t, &c1, HumanGoal::Clear, human())).unwrap();
    let (mut stops, mut goals) = (Vec::new(), Vec::new());
    for (_, e) in s.core.store().events_after(after, 1_000).unwrap() {
        match e.kind {
            EventKind::StopChanged {
                stopped,
                by,
                evidence,
                ..
            } => stops.push((stopped, by, evidence)),
            EventKind::GoalChanged { by, .. } => goals.push(by),
            _ => {}
        }
    }
    stops.dedup(); // The confirmation of a stop says the same.
    let by = |stopped, a: Author, e| (stopped, Some(a), e);
    assert_eq!(
        stops,
        [
            by(true, other.clone(), Some(Carried)),
            by(false, human(), None),
            by(true, human(), Some(Presumed)),
            by(false, human(), Some(Presumed)),
        ]
    );
    // Resumed, paused, cleared.
    assert_eq!(goals, [human(), other, human()].map(Some));
    let old = r#"{"event":"stop_changed","conversation":"c1","stopped":true}"#;
    let old: EventKind = serde_json::from_str(old).unwrap();
    assert!(matches!(old, EventKind::StopChanged { by: None, .. }));
}
