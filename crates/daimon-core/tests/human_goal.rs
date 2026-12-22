//! A person's goal controls (`/goal`, `/goal pause|resume|clear|OBJECTIVE`)
//! through [`Core::human_goal`]: a paused goal resumed by its human really
//! goes on, on every harness family the entry serves (Codex's native goal
//! held paused by its adapter, Claude's and Antigravity's stop hook), on an
//! idle conversation, while a turn runs (once, never twice), in a stopped
//! conversation (after its Resume), and after a restart.

mod common;

use std::path::Path;

use common::{Sim, c, config, human};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ControllerOp, ControllerRefusal,
    ControllerReply, InterruptSupport, NativeGoal, Request,
};
use daimon_core::engine::{GoalChange, HumanGoal};
use daimon_core::ids::{RequestId, SessionId};
use daimon_core::model::{Author, GoalStatus};

/// The capabilities each production adapter declares (codex-contract
/// app-server, claude-contract agent-sdk, antigravity-sdk sdk).
fn family(name: &str) -> Capabilities {
    let pause = name == "codex";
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

const FAMILIES: [&str; 3] = ["codex", "claude", "antigravity"];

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
        assert!(text.contains("the goal was resumed"), "{fam}: {text}");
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
        // The stop hook asks too. One of the two continues the goal, never
        // both: the core's own continuation (then the hook is refused as
        // busy) or the hook's (then it took the person's resume).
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
            hook_went_on ^ core.is_some(),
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
        resume(&mut s);
        s.complete(&sid, &turn, "done meanwhile");
        s.advance(1_000);
        let text = continued(&mut s, &sid).unwrap_or_else(|| panic!("{fam}: not continued"));
        assert!(text.contains("the goal was resumed"), "{fam}: {text}");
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
        assert!(text.contains("the goal was resumed"), "{fam}: {text}");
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
        assert!(text.contains("the goal was resumed"), "{fam}: {text}");
    }
}

#[test]
fn the_answers_say_what_happened() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), family("claude"));
    let sid = s.conversation("c1", "claude");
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
    // A goal set by its human starts, as the old engine's /goal did.
    let (turn, inputs) = s.start(&sid);
    assert!(
        inputs[0].text.contains("a person set this goal"),
        "{}",
        inputs[0].text
    );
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
        assert!(text.contains("the goal was resumed"), "{fam}: {text}");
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
/// really continues on an idle conversation, Codex's included.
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
    let (mut s, _sid) = paused(&dir.path().join("core.db"), "codex");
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
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), family("codex"));
        let sid = s.conversation("c1", "codex");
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
            let text = continued(&mut s, &sid).expect("the goal goes on");
            assert!(text.contains("the goal was resumed"), "{text}");
        }
    }
}
