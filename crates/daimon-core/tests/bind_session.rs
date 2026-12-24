//! The owner binds a conversation back to a session it already had
//! (`owner-socket`): a session change as a renewal is, undone by binding the
//! replaced one.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, Request};
use daimon_core::engine::HumanGoal;
use daimon_core::events::EventKind;
use daimon_core::ids::{HarnessName, SessionId};
use daimon_core::model::Author;
use daimon_core::{CoreError, Store};

fn bind(s: &mut Sim, to: &SessionId) -> Result<SessionId, CoreError> {
    let by = Author::Module {
        name: "operator".into(),
    };
    let t = s.t();
    let bound = s
        .core
        .bind_session(t, &c("c1"), to, by, "the wrong one".into());
    s.drain();
    bound
}

fn renew(s: &mut Sim) -> SessionId {
    let t = s.t();
    let renewed = s
        .core
        .renew_session(t, &c("c1"), human(), "a new one".into(), None);
    s.drain();
    renewed.unwrap()
}

fn native(s: &Sim) -> Option<String> {
    s.obs().conversations[0].native_session.clone()
}

/// c1 answered once in its first session, was renewed, and answered once in
/// the second: both, with their native ones.
fn two() -> (Sim, SessionId, SessionId, String) {
    two_in(Store::memory().unwrap())
}

fn two_in(store: Store) -> (Sim, SessionId, SessionId, String) {
    let mut s = Sim::with(config(), store, caps());
    let first = s.conversation("c1", "alpha");
    s.say("c1", "remember blue");
    s.serve(&first, "blue it is");
    let of_first = native(&s).unwrap();
    s.exit(&first);
    let second = renew(&mut s);
    s.boot(&second);
    s.say("c1", "remember green");
    s.serve(&second, "green it is");
    (s, first, second, of_first)
}

#[test]
fn it_goes_on_in_the_earlier_native_session_and_back() {
    let (mut s, first, second, of_first) = two();
    let of_second = native(&s).unwrap();
    s.exit(&second);
    let bound = bind(&mut s, &first).unwrap();
    assert!(bound != first && bound != second, "a revision of its own");
    let states: Vec<_> = s.core.sessions(&c("c1")).unwrap();
    let archived = |id: &SessionId| {
        let v = states.iter().find(|v| &v.session == id).unwrap();
        (v.state, v.current, v.turns)
    };
    assert_eq!(archived(&first), ("archived", false, 1));
    assert_eq!(archived(&second), ("archived", false, 1));
    s.boot(&bound);
    let asked = s.resumed.last().cloned();
    assert_eq!(asked, Some((bound.clone(), Some(of_first))));
    // Its next prompt says what it missed, once.
    s.say("c1", "which colours?");
    let Some(Request::Prepare {
        turn, continuity, ..
    }) = s.take_request(&bound, |r| matches!(r, Request::Prepare { .. }))
    else {
        panic!("no turn")
    };
    let missed = continuity.expect("the record");
    assert!(missed.contains(&of_second), "{missed}");
    assert!(missed.contains("remember green"), "{missed}");
    assert!(!missed.contains("compacted"), "{missed}");
    s.event(&bound, AdapterEvent::Prepared { turn: turn.clone() });
    s.complete(&bound, &turn, "blue and green");
    s.say("c1", "thanks");
    s.advance(1_000);
    let again = s.take_request(&bound, |r| matches!(r, Request::Prepare { .. }));
    let Some(Request::Prepare {
        turn,
        continuity: None,
        ..
    }) = again
    else {
        panic!("told twice: {again:?}")
    };
    // Not beside a turn; and undone by the name of the one replaced.
    assert!(matches!(bind(&mut s, &second), Err(CoreError::Busy(_))));
    s.event(&bound, AdapterEvent::Prepared { turn: turn.clone() });
    s.complete(&bound, &turn, "welcome");
    s.exit(&bound);
    bind(&mut s, &second).unwrap();
    // The log keeps each, with who and why.
    let logged = s.core.store().events_after(0, 10_000).unwrap();
    let kept: Vec<_> = (logged.into_iter())
        .filter_map(|(_, e)| match e.kind {
            EventKind::SessionRenewed {
                bound: Some(b),
                by,
                reason,
                ..
            } => Some((b, by, reason)),
            _ => None,
        })
        .collect();
    let operator = Author::Module {
        name: "operator".into(),
    };
    let why = "the wrong one".to_string();
    assert_eq!(
        kept,
        [
            (first, operator.clone(), why.clone()),
            (second, operator, why)
        ]
    );
    assert_eq!(native(&s), Some(of_second));
}

#[test]
fn what_is_not_a_session_of_the_conversation_is_never_bound() {
    let (mut s, first, second, _) = two();
    let other = s.conversation("c2", "alpha");
    s.exit(&second);
    let before = s.core.sessions(&c("c1")).unwrap().len();
    let why = |s: &mut Sim, to: &SessionId| match bind(s, to) {
        Err(CoreError::Rejected(why)) => why,
        got => panic!("{to}: {got:?}"),
    };
    assert!(why(&mut s, &other).contains("not a session that c1 had"));
    assert!(why(&mut s, &SessionId::new("c1~9")).contains("not a session that c1 had"));
    assert!(why(&mut s, &second).contains("serves already"));
    // A goal goes on by itself, also a paused one once it is resumed.
    let t = s.t();
    let goal = |op| (c("c1"), op, human());
    let (at, op, by) = goal(HumanGoal::Set("keep going".into()));
    s.core.human_goal(t, &at, op, by).unwrap();
    s.drain();
    assert!(why(&mut s, &first).contains("/goal clear"));
    let (at, op, by) = goal(HumanGoal::Clear);
    let t = s.t();
    s.core.human_goal(t, &at, op, by).unwrap();
    s.drain();
    // One of another harness needs the switch first.
    let t = s.t();
    let by = human();
    s.core
        .switch_harness(
            t,
            &c("c1"),
            HarnessName::new("beta"),
            by,
            "try".into(),
            None,
            vec![],
        )
        .unwrap();
    s.drain();
    assert!(why(&mut s, &first).contains("switch the harness first"));
    assert_eq!(s.core.sessions(&c("c1")).unwrap().len(), before + 1);
}

/// Goes to another directory, with the session that serves open.
fn moved(s: &mut Sim, to: &str) {
    s.core.check_relocate(&c("c1")).unwrap();
    let t = s.t();
    s.core.relocate(t, &c("c1"), to.into()).unwrap();
    s.drain();
    let workspace = to.to_string();
    let sid = s.obs().conversations[0].session.clone().unwrap();
    s.event(&sid, AdapterEvent::Relocated { workspace });
    assert_eq!(s.obs().conversations[0].workspace, to);
}

/// One an earlier release archived, which kept no directory of it: it worked
/// where the conversation was until its first move, and is held to that.
#[test]
fn one_archived_before_directories_were_kept_is_held_to_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.db");
    let (s, first, second, _) = two_in(Store::open(&path).unwrap());
    let old = s.obs().conversations[0].workspace.clone();
    let now = s.now + 10;
    drop(s);
    let db = rusqlite::Connection::open(&path).unwrap();
    let changed = db.execute(
        "UPDATE docs SET body = json_remove(body, '$.workspace') WHERE kind = 'session' AND id = ?1",
        [&first.0],
    );
    assert_eq!(changed.unwrap(), 1);
    drop(db);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    s.boot(&second);
    let can = |s: &Sim| s.core.sessions(&c("c1")).unwrap()[0].bindable;
    assert!(can(&s), "never moved");
    moved(&mut s, "/elsewhere");
    moved(&mut s, "/further");
    s.exit(&second);
    let refused = bind(&mut s, &first).unwrap_err().to_string();
    assert!(refused.contains(&old), "{refused}");
    s.boot(&second);
    moved(&mut s, &old);
    s.exit(&second);
    bind(&mut s, &first).unwrap();
}

#[test]
fn one_that_worked_in_another_directory_is_bound_once_it_is_back_there() {
    let (mut s, first, second, _) = two();
    let old = s.obs().conversations[0].workspace.clone();
    moved(&mut s, "/elsewhere");
    s.exit(&second);
    let refused = bind(&mut s, &first).unwrap_err().to_string();
    assert!(
        refused.contains(&old) && refused.contains("move it there first"),
        "{refused}"
    );
    s.boot(&second);
    moved(&mut s, &old);
    s.exit(&second);
    bind(&mut s, &first).unwrap();
}
