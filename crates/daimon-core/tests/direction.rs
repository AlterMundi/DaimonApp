//! What directs the work comes back after a compaction (#1914): the goal, the
//! commission a turn works on and the owner's files, as they are then; by which
//! way, and what the receipt says. The record of the human is in
//! `compaction.rs`.

mod common;

use std::sync::{Arc, Mutex};

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{AdapterEvent, ControllerOp, ControllerReply, Request};
use daimon_core::direction::{Direction, DirectionFile};
use daimon_core::engine::continuity::BLOCK_MAX;
use daimon_core::ids::{RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    Author, ConsultScope, FileGiven, RefusalReason, Restoration, RestoreCause, RestoreRoute,
    TurnResult, Visibility,
};
use daimon_core::{CoreConfig, Store};

/// The owner's files, as each test leaves them.
#[derive(Debug, Default)]
struct Files(Mutex<Vec<DirectionFile>>);

fn holds(path: &str, directs: bool, text: &str) -> DirectionFile {
    DirectionFile {
        path: path.into(),
        directs,
        bytes: text.len() as u64,
        sha256: Some(daimon_core::files::digest(text.as_bytes())),
        text: Some(text.into()),
        gap: None,
    }
}

impl Files {
    fn role(&self, text: &str) {
        *self.0.lock().unwrap() = vec![
            holds("/w/ROLE.md", true, text),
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
            project: None,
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

/// What is pending, and the receipts but the one of its first prompt.
fn restorations(s: &Sim, conv: &str) -> (Option<Timestamp>, Vec<Restoration>) {
    let (pending, mut given) = receipts(s, conv);
    given.retain(|r| r.cause != RestoreCause::Opened);
    (pending, given)
}

fn receipts(s: &Sim, conv: &str) -> (Option<Timestamp>, Vec<Restoration>) {
    let all = s.obs().conversations;
    let one = all.into_iter().find(|x| x.id == c(conv)).unwrap();
    (one.compacted, one.restorations)
}

/// A text of about this size, in lines of this many bytes.
fn lines(what: &str, bytes: usize, line: usize) -> String {
    let mut out = String::new();
    while out.len() < bytes {
        let n = out.len();
        let begins = format!("{what} {n} ");
        out.push_str(&begins);
        out.push_str(&"x".repeat(line.saturating_sub(begins.len() + 1)));
        out.push('\n');
    }
    out.truncate(bytes - 1);
    out.push('.');
    out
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

/// A renewal is no compaction: the new session gets the files with its first
/// prompt, as they are then and not when it was made.
#[test]
fn a_renewed_session_gets_the_files_that_direct_it() {
    let (mut s, files, sid, turn) = directed();
    let t = s.t();
    s.core.pause_goal(t, &c("c2"), &human()).unwrap();
    s.drain();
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
    assert!(seed.contains("Continuity seed") && !seed.contains("the role of"));
    files.role("the role of the morning after");
    let block = next_prompt(&mut s, &new).expect("the files");
    for says in ["the role of the morning after", "The old goal", "is new"] {
        assert!(block.contains(says), "{says}: {block}");
    }
    assert!(!block.contains("the role of now"), "{block}");
    let (_, given) = receipts(&s, "c2");
    assert_eq!(given.len(), 1);
    assert_eq!(
        (given[0].cause, given[0].route),
        (RestoreCause::Opened, RestoreRoute::NextPrompt)
    );
    assert_eq!(next_prompt(&mut s, &new), None, "given once");
}

/// Files as long as real ones are given whole; one that is longer than the
/// room is cut in sight, and one to resume from is only named: the receipt
/// says which, and has the last two as gaps.
#[test]
fn files_go_whole_and_the_receipt_says_of_each_what_was_given() {
    let (mut s, files, sid, turn) = directed();
    let (rules, heading) = (lines("rule", 9_798, 70), lines("heading", 14_268, 70));
    let plan = lines("plan", 20_000, 70);
    let long = lines("long", 50_000, 70);
    let give = |s: &mut Sim, all: Vec<DirectionFile>, request: &str| {
        *files.0.lock().unwrap() = all;
        compacts(s, &sid, &turn, request);
        let block = back(s, &sid).expect("a block");
        takes(s, &sid, request, block.len() as u64);
        (block, restorations(s, "c2").1.pop().expect("a receipt"))
    };
    let flat = |t: &str| t.replace('\n', "\n    ");
    let whole = vec![
        holds("/w/RULES.md", true, &rules),
        holds("/w/HEADING.md", true, &heading),
        holds("/w/PLAN.md", false, &plan),
    ];
    let (block, receipt) = give(&mut s, whole, "r1");
    assert!(block.contains(&flat(&rules)) && block.contains(&flat(&heading)));
    assert!(!block.contains("plan 0 ") && block.contains("/w/PLAN.md (20000 bytes, sha256:"));
    let given = |r: &Restoration| r.files.iter().map(|f| f.given).collect::<Vec<_>>();
    assert_eq!(
        given(&receipt),
        [FileGiven::Whole, FileGiven::Whole, FileGiven::Pointer]
    );
    assert_eq!(receipt.gaps.len(), 1);
    assert!(receipt.gaps[0].contains("/w/PLAN.md is only named"));
    let cut = vec![
        holds("/w/LONG.md", true, &long),
        holds("/w/RULES.md", true, &rules),
        DirectionFile {
            text: None,
            ..holds("/w/PICTURE", true, "x")
        },
    ];
    let (block, receipt) = give(&mut s, cut, "r2");
    assert!(block.contains("long 0 ") && !block.contains(&long[long.len() - 80..]));
    assert!(block.contains("[CUT HERE: read the rest in /w/LONG.md before you go on]"));
    assert_eq!(
        given(&receipt),
        [FileGiven::Cut, FileGiven::Pointer, FileGiven::Pointer]
    );
    for (gap, says) in receipt.gaps.iter().zip([
        "/w/LONG.md is cut",
        "/w/RULES.md is only named",
        "/w/PICTURE is only named",
    ]) {
        assert!(gap.contains(says), "{says}: {gap}");
    }
}

/// Everything at its longest, in the lines that the margin makes the most of:
/// the block is no longer than what a harness is told to expect.
#[test]
fn the_longest_block_is_within_its_bound() {
    let (mut s, files, sid, turn) = directed();
    let short = "ab\n".repeat(40_000);
    s.complete(&sid, &turn, "done");
    for _ in 0..8 {
        s.say("c2", &"\u{1F600}\n".repeat(1_500));
        let (turn, _) = s.start(&sid);
        s.complete(&sid, &turn, &"\u{1F600}\n".repeat(1_500));
    }
    s.say("c2", "begin");
    let (first, _) = s.start(&sid);
    for n in 0..9 {
        s.module("c2", &format!("{n} {}", "a\n".repeat(1_000)));
    }
    s.complete(&sid, &first, "begun");
    let (turn, inputs) = s.start(&sid);
    assert!(inputs.len() > 6, "{} requests", inputs.len());
    let deep = |n: usize| format!("/{}/{n}", "\u{1F600}".repeat(200));
    let mut all: Vec<_> = (0..12).map(|n| holds(&deep(n), true, &short)).collect();
    all[1].gap = Some("w".repeat(900));
    *files.0.lock().unwrap() = all;
    aims(&mut s, &short);
    compacts(&mut s, &sid, &turn, "r1");
    let block = back(&mut s, &sid).expect("a block");
    assert!(
        (62_000..=BLOCK_MAX).contains(&block.len()),
        "{} bytes",
        block.len()
    );
    takes(&mut s, &sid, "r1", 1);
    let receipt = restorations(&s, "c2").1.pop().expect("a receipt");
    assert_eq!(receipt.files.len(), 8);
    for gap in ["4 more files", "3 more requests", "the goal is cut"] {
        assert!(receipt.gaps.iter().any(|g| g.contains(gap)), "{gap}");
    }
}

/// A harness that went on without it says why: health shows it while it is
/// pending, and the receipt of the prompt that brings it keeps it.
#[test]
fn why_it_was_not_given_at_once_is_known() {
    let (mut s, _, sid, turn) = directed();
    let why = |s: &Sim| {
        let all = s.core.compactions();
        let view = all.into_iter().find(|v| v.conversation == c("c2")).unwrap();
        (view.pending_since.is_some(), view.pending_why)
    };
    let gone_on = |s: &mut Sim, why: &str| {
        let why = why.to_owned();
        s.event(&sid, AdapterEvent::NotRestored { why });
    };
    gone_on(&mut s, "of nothing");
    assert_eq!(why(&s), (false, None), "nothing was pending");
    compacts(&mut s, &sid, &turn, "r1");
    gone_on(&mut s, "too long");
    assert_eq!(why(&s), (true, Some("too long".into())));
    compacts(&mut s, &sid, &turn, "r2");
    assert_eq!(why(&s), (true, None), "that was of the one before");
    gone_on(&mut s, "too late");
    s.complete(&sid, &turn, "done");
    assert!(next_prompt(&mut s, &sid).is_some());
    assert_eq!(why(&s), (false, None));
    let given = restorations(&s, "c2").1;
    let told: Vec<_> = given.iter().map(|r| (r.route, r.why.as_deref())).collect();
    assert_eq!(
        told,
        [
            (RestoreRoute::NotGiven, Some("too long")),
            (RestoreRoute::NextPrompt, Some("too late"))
        ]
    );
}

/// The entry dies after it committed a turn that carried the block, and that
/// turn turns out refused before any work: the block is owed again, and the
/// receipt that said it was given is gone.
#[test]
fn a_turn_refused_after_the_entry_started_again_gives_the_block_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c2", "y");
    s.say("c2", "Plan the release");
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "planned");
    s.event(&sid, AdapterEvent::Compacted { turn: None });
    s.say("c2", "and now?");
    let (turn, _) = s.start(&sid);
    let (pending, given) = receipts(&s, "c2");
    assert_eq!((pending, given.len()), (None, 1));
    assert_eq!(given[0].turn.as_ref(), Some(&turn));
    let now = s.now;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now + 10);
    let result = TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Busy,
        reset: None,
    };
    s.outcome(&sid, &turn, result);
    let (pending, given) = receipts(&s, "c2");
    assert!(pending.is_some() && given.is_empty(), "{given:?}");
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

/// `c1` answered in a session, was renewed, answered in another, and the owner
/// bound the first one again, which has the files and a goal of now.
fn bound() -> (Sim, SessionId, SessionId, String) {
    let files = Arc::new(Files::default());
    files.role("the role at the start");
    let config = CoreConfig {
        direction: Some(files.clone()),
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let first = s.conversation("c1", "x");
    s.say("c1", "remember blue");
    s.serve(&first, "blue it is");
    s.exit(&first);
    let t = s.t();
    let why = "a new one".to_owned();
    let second = s
        .core
        .renew_session(t, &c("c1"), human(), why, None)
        .unwrap();
    s.drain();
    s.boot(&second);
    s.say("c1", "remember green");
    s.serve(&second, "green it is");
    let native = s.obs().conversations[0].native_session.clone().unwrap();
    s.exit(&second);
    let t = s.t();
    let by = Author::Module {
        name: "operator".into(),
    };
    let sid = s
        .core
        .bind_session(t, &c("c1"), &first, by, "the wrong one".into())
        .unwrap();
    s.drain();
    let t = s.t();
    s.core
        .set_goal(t, &c("c1"), "The goal of now".into(), human())
        .unwrap();
    s.core.pause_goal(t, &c("c1"), &human()).unwrap();
    s.drain();
    files.role("the role of now");
    s.boot(&sid);
    (s, sid, second, native)
}

fn prepared(s: &mut Sim, sid: &SessionId, words: &str) -> (TurnId, Option<String>) {
    s.say("c1", words);
    let sent = s.take_request(sid, |r| matches!(r, Request::Prepare { .. }));
    let Some(Request::Prepare {
        turn, continuity, ..
    }) = sent
    else {
        panic!("no turn: {sent:?}")
    };
    s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
    (turn, continuity)
}

/// A session that was bound again is told, in one prompt, what it was bound
/// from and what happened meanwhile, and what directs it now; the receipt says
/// that it was bound, and names no compaction. Refused before any work, it is
/// told again, whole.
#[test]
fn a_bound_session_is_told_what_it_missed_and_what_directs_it() {
    let (mut s, sid, second, native) = bound();
    let says = |block: &str| {
        for says in [
            "bound this conversation back",
            native.as_str(),
            "remember green",
            "the role of now",
            "The goal of now",
        ] {
            assert!(block.contains(says), "{says}: {block}");
        }
        assert!(!block.contains("compacted"), "{block}");
    };
    let health = |s: &Sim| s.core.compactions().remove(0);
    assert_eq!(health(&s).pending_since, None, "it did not compact");
    let (turn, block) = prepared(&mut s, &sid, "which colours?");
    says(&block.expect("a block"));
    let receipt = receipts(&s, "c1").1.pop().expect("a receipt");
    assert_eq!(
        (receipt.cause, receipt.route),
        (RestoreCause::Bound, RestoreRoute::NextPrompt)
    );
    assert_eq!(receipt.bound_after.unwrap().session, second);
    assert_eq!(receipt.files[0].given, FileGiven::Whole);
    assert!(receipt.goal.is_some());
    let refused = TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Unavailable,
        reset: None,
    };
    s.outcome(&sid, &turn, refused);
    let all = receipts(&s, "c1").1;
    assert!(all.iter().all(|r| r.cause != RestoreCause::Bound));
    let (turn, block) = prepared(&mut s, &sid, "and now?");
    says(&block.expect("a block"));
    s.complete(&sid, &turn, "blue and green");
    let (_, block) = prepared(&mut s, &sid, "thanks");
    assert_eq!(block, None, "told once");
}

/// It compacts before a prompt told it: both are said, at once or with the
/// prompt, and the receipt names both.
#[test]
fn a_bound_session_that_compacts_first_is_told_both() {
    for at_once in [false, true] {
        let (mut s, sid, second, native) = bound();
        s.event(&sid, AdapterEvent::Compacted { turn: None });
        let block = if at_once {
            asks(&mut s, &sid, "r1");
            let block = back(&mut s, &sid);
            takes(&mut s, &sid, "r1", 7);
            block
        } else {
            prepared(&mut s, &sid, "which colours?").1
        };
        let block = block.expect("a block");
        for says in [
            "bound this conversation back",
            native.as_str(),
            "Your harness compacted",
            "the role of now",
        ] {
            assert!(block.contains(says), "{at_once}, {says}: {block}");
        }
        let (pending, mut all) = receipts(&s, "c1");
        let receipt = all.pop().expect("a receipt");
        assert_eq!((pending, receipt.cause), (None, RestoreCause::Compacted));
        assert_eq!(receipt.bound_after.unwrap().session, second);
        if at_once {
            assert_eq!(prepared(&mut s, &sid, "and now?").1, None);
        }
    }
}
