//! What directs the work comes back after a compaction (#1914): the goal, the
//! commission a turn works on and the owner's files, as they are then; by which
//! way, and what the receipt says. The record of the human is in
//! `compaction.rs`.

mod common;

use std::sync::{Arc, Mutex};

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, ControllerOp, ControllerReply, Request};
use daimon_core::direction::{Direction, DirectionFile};
use daimon_core::ids::{RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{ConsultScope, Restoration, RestoreCause, RestoreRoute, Visibility};
use daimon_core::{CoreConfig, Store};

/// The owner's files, as each test leaves them.
#[derive(Debug, Default)]
struct Files(Mutex<Vec<DirectionFile>>);

impl Files {
    fn role(&self, text: &str) {
        *self.0.lock().unwrap() = vec![
            DirectionFile {
                path: "/w/ROLE.md".into(),
                role: true,
                bytes: text.len() as u64,
                sha256: Some(daimon_core::files::digest(text.as_bytes())),
                text: Some(text.into()),
                gap: None,
            },
            DirectionFile {
                path: "/w/PLAN.md".into(),
                gap: Some("No such file".into()),
                ..DirectionFile::default()
            },
        ];
    }
}

impl Direction for Files {
    fn now(&self, _: &str) -> Vec<DirectionFile> {
        self.0.lock().unwrap().clone()
    }
}

/// `c2` works on a commission of `c1`, with a goal and a role.
fn directed() -> (Sim, Arc<Files>, SessionId, TurnId) {
    let files = Arc::new(Files::default());
    let config = CoreConfig {
        direction: Some(files.clone()),
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let (one, two) = (s.conversation("c1", "x"), s.conversation("c2", "y"));
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    files.role("the role at the start");
    s.say("c1", "get a verdict");
    let (turn, _) = s.start(&one);
    let event = AdapterEvent::ControllerCall {
        call: RequestId::new("k1"),
        turn: Some(turn.clone()),
        op: ControllerOp::Consult {
            to: c("c2"),
            question: "judge it".into(),
            scope: ConsultScope::Conversation,
            visibility: Visibility::Shared,
        },
    };
    s.event(&one, event);
    let reply = s.take_request(&one, |r| matches!(r, Request::Controller { .. }));
    let Some(Request::Controller { reply, .. }) = reply else {
        panic!("{reply:?}")
    };
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(&one, &turn, "asked");
    let (turn, _) = s.start(&two);
    aims(&mut s, "The old goal");
    (s, files, two, turn)
}

fn aims(s: &mut Sim, objective: &str) {
    let t = s.t();
    s.core
        .set_goal(t, &c("c2"), objective.into(), human())
        .unwrap();
    s.drain();
}

fn asks(s: &mut Sim, sid: &SessionId, request: &str) {
    let request = RequestId::new(request);
    s.event(sid, AdapterEvent::RestoreRequest { request });
}

fn compacts(s: &mut Sim, sid: &SessionId, turn: &TurnId, request: &str) {
    let turn = Some(turn.clone());
    s.event(sid, AdapterEvent::Compacted { turn });
    asks(s, sid, request);
}

fn takes(s: &mut Sim, sid: &SessionId, request: &str, bytes: u64) {
    let request = RequestId::new(request);
    s.event(sid, AdapterEvent::Restored { request, bytes });
}

/// What the harness that waits is answered.
fn back(s: &mut Sim, sid: &SessionId) -> Option<String> {
    match s.take_request(sid, |r| matches!(r, Request::Restore { .. })) {
        Some(Request::Restore { continuity, .. }) => continuity,
        other => panic!("not answered: {other:?}"),
    }
}

fn restorations(s: &Sim, conv: &str) -> (Option<Timestamp>, Vec<Restoration>) {
    let all = s.obs().conversations;
    let one = all.into_iter().find(|x| x.id == c(conv)).unwrap();
    (one.compacted, one.restorations)
}

/// Goes on to the next prompt, and gives what it brings of the direction.
fn next_prompt(s: &mut Sim, sid: &SessionId) -> Option<String> {
    s.say("c2", "and now?");
    let next = s.sent.iter().find_map(|(of, r)| match r {
        Request::Prepare { continuity, .. } if of == sid => Some(continuity.clone()),
        _ => None,
    });
    let (turn, _) = s.start(sid);
    s.complete(sid, &turn, "answered");
    next.expect("a prompt")
}

/// Goal and role changed since the turn began: a compaction gives them back
/// as they are now, before the model goes on, and every one does.
#[test]
fn each_compaction_gives_the_direction_of_now_back_at_once() {
    let (mut s, files, sid, turn) = directed();
    files.role("the role of now");
    aims(&mut s, "The new goal");
    compacts(&mut s, &sid, &turn, "r1");
    let block = back(&mut s, &sid).expect("a block");
    for says in [
        "The new goal",
        "the role of now",
        "This turn works on commission",
        "judge it",
        "/w/PLAN.md could not be read: No such file",
    ] {
        assert!(block.contains(says), "{says}: {block}");
    }
    assert!(!block.contains("old goal") && !block.contains("at the start"));
    // Not a receipt until the harness took it.
    assert!(restorations(&s, "c2").0.is_some());
    takes(&mut s, &sid, "r1", 77);
    let (pending, given) = restorations(&s, "c2");
    assert_eq!((pending, given.len()), (None, 1));
    assert_eq!((given[0].route, given[0].bytes), (RestoreRoute::AtOnce, 77));
    assert_eq!(given[0].goal, Some(s.obs().goals[0].revision));
    assert_eq!((given[0].files.len(), given[0].gaps.len()), (2, 1));
    // The second one in the same turn.
    files.role("the role of later");
    compacts(&mut s, &sid, &turn, "r2");
    let block = back(&mut s, &sid).expect("a block");
    assert!(block.contains("the role of later"), "{block}");
    takes(&mut s, &sid, "r2", 5);
    assert_eq!(restorations(&s, "c2").1.len(), 2);
    // The next prompt repeats none of it.
    s.complete(&sid, &turn, "done");
    assert_eq!(next_prompt(&mut s, &sid), None);
}

/// A harness that did not take the answer, or whose worker ended first: what
/// was not taken goes with the next prompt.
#[test]
fn a_compaction_nobody_answered_is_repaired_by_the_next_prompt() {
    for ended in [false, true] {
        let (mut s, _, sid, turn) = directed();
        compacts(&mut s, &sid, &turn, "r1");
        assert!(back(&mut s, &sid).is_some());
        if ended {
            s.exit(&sid);
            s.boot(&sid);
            // Said of a worker that is no more, it gives nothing.
            takes(&mut s, &sid, "r1", 1);
        }
        let (pending, given) = restorations(&s, "c2");
        assert!(pending.is_some() && given.is_empty(), "{ended}");
        if ended {
            continue;
        }
        s.complete(&sid, &turn, "done");
        let block = next_prompt(&mut s, &sid).expect("a block");
        assert!(block.contains("the role at the start") && block.contains("The old goal"));
        let (pending, given) = restorations(&s, "c2");
        assert_eq!((pending, given.len()), (None, 1));
        assert_eq!(given[0].route, RestoreRoute::NextPrompt);
    }
}

/// The prompt already carried it when the harness asks (one that compacted as
/// its last turn ended): it is let go with nothing, and not told twice.
#[test]
fn a_prompt_that_carried_it_leaves_nothing_to_give() {
    let (mut s, _, sid, turn) = directed();
    let of = Some(turn.clone());
    s.event(&sid, AdapterEvent::Compacted { turn: of });
    s.complete(&sid, &turn, "done");
    s.say("c2", "and now?");
    s.start(&sid);
    asks(&mut s, &sid, "r1");
    assert_eq!(back(&mut s, &sid), None);
}

/// A renewal is no compaction: the new session gets the files with its seed.
#[test]
fn a_renewed_session_gets_the_files_that_direct_it() {
    let (mut s, files, sid, turn) = directed();
    s.complete(&sid, &turn, "done");
    files.role("the role of now");
    s.exit(&sid);
    let t = s.t();
    let why = "to begin anew".to_owned();
    let new = s
        .core
        .renew_session(t, &c("c2"), human(), why, None)
        .unwrap();
    s.drain();
    s.boot(&new);
    let (_, opened_with) = s.seeds.pop().expect("opened");
    let seed = opened_with.expect("a seed");
    assert!(seed.contains("Continuity seed") && seed.contains("the role of now"));
    assert!(restorations(&s, "c2").1.is_empty());
}

/// The goal and what follows it are whole however much the human wrote; one
/// too long to go whole is said to be cut, to the harness and in the receipt.
#[test]
fn the_goal_goes_whole_and_takes_nothing_from_the_rest() {
    let (mut s, _, sid, turn) = directed();
    for _ in 0..8 {
        s.say("c2", &"\u{1F600}".repeat(1_500));
    }
    let only = "ONLY-IN-THE-MIDDLE";
    let wide = "\u{1F600}".repeat(700);
    aims(
        &mut s,
        &format!("{wide}{}{only}{}", "a".repeat(2_100), "b".repeat(1_100)),
    );
    compacts(&mut s, &sid, &turn, "r1");
    let block = back(&mut s, &sid).expect("a block");
    for says in [
        only,
        "This turn works on",
        "the role at the start",
        "PLAN.md",
    ] {
        assert!(block.contains(says), "{says}: {block}");
    }
    takes(&mut s, &sid, "r1", 1);
    let cut = |s: &Sim| {
        let (_, given) = restorations(s, "c2");
        let gaps = &given.last().expect("a receipt").gaps;
        gaps.iter().any(|g| g.contains("the goal is cut"))
    };
    assert!(!cut(&s));
    aims(&mut s, &"long ".repeat(4_000));
    compacts(&mut s, &sid, &turn, "r2");
    let block = back(&mut s, &sid).expect("a block");
    assert!(block.contains("CUT HERE") && block.contains("PLAN.md"));
    takes(&mut s, &sid, "r2", 1);
    assert!(cut(&s));
}

/// A harness that is started again with its session is given the owner's files
/// as they are now with its next prompt, once, under its own cause.
#[test]
fn a_restarted_session_gets_the_files_as_they_are_now() {
    let (mut s, files, sid, turn) = directed();
    let t = s.t();
    s.core.pause_goal(t, &c("c2"), &human()).unwrap();
    s.drain();
    s.complete(&sid, &turn, "done");
    assert_eq!(next_prompt(&mut s, &sid), None, "it only began");
    s.exit(&sid);
    files.role("the role of now");
    s.boot(&sid);
    let block = next_prompt(&mut s, &sid).expect("the files");
    assert!(block.contains("the role of now") && block.contains("started again"));
    assert!(!block.contains("compacted this"), "{block}");
    let (pending, given) = restorations(&s, "c2");
    assert_eq!((pending, given.len()), (None, 1));
    assert_eq!(given[0].cause, RestoreCause::Restarted);
    assert_eq!((given[0].files.len(), given[0].gaps.len()), (2, 1));
    assert_eq!(next_prompt(&mut s, &sid), None, "given once");
}

/// A compaction that got nothing back stays known after the next one did.
#[test]
fn health_keeps_the_compaction_nobody_answered() {
    let (mut s, _, sid, turn) = directed();
    compacts(&mut s, &sid, &turn, "r1");
    back(&mut s, &sid).expect("answered, and never taken");
    let first = restorations(&s, "c2").0.expect("pending");
    compacts(&mut s, &sid, &turn, "r2");
    back(&mut s, &sid).expect("a block");
    takes(&mut s, &sid, "r2", 1);
    let all = s.core.compactions();
    let view = all.iter().find(|v| v.conversation == c("c2")).unwrap();
    assert_eq!((view.pending_since, &view.not_given), (None, &vec![first]));
    let last = view.last.as_ref().expect("the second");
    assert_eq!(last.route, RestoreRoute::AtOnce);
}
