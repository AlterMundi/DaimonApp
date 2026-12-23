//! The project travels with the work (#1914): who is given a project's
//! guide, when, at which revision, and what a result says of it.

mod common;

use std::sync::{Arc, Mutex};

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, ControllerOp, ControllerReply, ProjectContext, RecoveredTurn, Request, SteerAck,
    TurnInput,
};
use daimon_core::engine::{LOOK_MAX_MS, REASSESS_MAX};
use daimon_core::ids::{RequestId, SessionId, TurnId};
use daimon_core::model::{
    ConsultScope, DeliveryKind, ReportState, ResultPart, Surface, TurnResult, Visibility,
};
use daimon_core::project::{Guide, KnownProject, Look, Projects};
use daimon_core::{CoreConfig, Store};

/// Projects `alpha` (also "Alpha Net") and `beta`, whose guides change by
/// hand: each revision with the files it changed.
#[derive(Debug, Default)]
struct Fake(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    /// Per project, the files each revision after the first changed.
    changes: std::collections::BTreeMap<String, Vec<Vec<String>>>,
    away: bool,
}

impl Fake {
    fn change(&self, project: &str, files: &[&str]) {
        let files = files.iter().map(ToString::to_string).collect();
        let mut state = self.0.lock().unwrap();
        state.changes.entry(project.into()).or_default().push(files);
    }

    fn away(&self, away: bool) {
        self.0.lock().unwrap().away = away;
    }
}

impl Projects for Fake {
    fn known(&self) -> Result<Vec<KnownProject>, String> {
        let one = |id: &str, aliases: &[&str]| KnownProject {
            id: id.into(),
            aliases: aliases.iter().map(ToString::to_string).collect(),
        };
        Ok(vec![one("alpha", &["Alpha Net"]), one("beta", &[])])
    }

    fn look(&self, project: &str, since: &[String]) -> Look {
        let held = self.0.lock().unwrap();
        let changes = held.changes.get(project).cloned().unwrap_or_default();
        let at = |r: &String| r.rsplit('-').next()?.parse::<usize>().ok();
        let compared = since
            .iter()
            .filter_map(|r| {
                let mut files = changes.get(at(r)?..)?.concat();
                files.sort();
                files.dedup();
                Some((r.clone(), files))
            })
            .collect();
        Look {
            guide: Some(Guide {
                revision: format!("{project}-{}", changes.len()),
                text: format!("guide of {project} number {}", changes.len()),
                brief: format!("brief of {project} number {}", changes.len()),
                gaps: Vec::new(),
                changed: compared,
            }),
            unverified: held.away.then(|| "its origin is away".into()),
        }
    }
}

fn with(source: &Arc<Fake>) -> CoreConfig {
    CoreConfig {
        projects: Some(source.clone()),
        turn_deadline_ms: 10 * LOOK_MAX_MS,
        ..config()
    }
}

fn sim() -> (Sim, Arc<Fake>) {
    let source = Arc::new(Fake::default());
    let s = Sim::with(with(&source), Store::memory().unwrap(), caps());
    (s, source)
}

fn call(s: &mut Sim, sid: &SessionId, turn: Option<&TurnId>, op: ControllerOp) -> ControllerReply {
    let call = RequestId::new("k");
    let turn = turn.cloned();
    s.event(sid, AdapterEvent::ControllerCall { call, turn, op });
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no reply: {other:?}"),
    }
}

fn works_for(s: &mut Sim, sid: &SessionId, name: &str) -> ControllerReply {
    let op = ControllerOp::Project {
        set: Some(name.into()),
        clear: false,
    };
    call(s, sid, None, op)
}

fn consult(to: &str, scope: ConsultScope, project: Option<&str>) -> ControllerOp {
    ControllerOp::Consult {
        to: c(to),
        question: "judge it".into(),
        scope,
        visibility: Visibility::Shared,
        project: project.map(Into::into),
    }
}

/// Starts the pending turn and gives what the harness is told of a project.
fn start(s: &mut Sim, sid: &SessionId) -> (TurnId, Vec<TurnInput>, Option<ProjectContext>) {
    let project = s.sent.iter().find_map(|(of, r)| match r {
        Request::Prepare { project, .. } if of == sid => Some(project.clone()),
        _ => None,
    });
    let (turn, inputs) = s.start(sid);
    (turn, inputs, project.flatten().map(|p| *p))
}

fn told(p: Option<ProjectContext>) -> ProjectContext {
    p.expect("the turn has a project")
}

/// What the human's topic was given, by kind.
fn posts(s: &Sim, kind: DeliveryKind) -> Vec<String> {
    let mut all: Vec<_> = s.obs().deliveries;
    all.retain(|d| d.kind == kind && d.destination.surface == Surface::Telegram);
    all.into_iter().map(|d| d.text).collect()
}

/// Asker `c1`, executor `c2`, both served.
fn two(s: &mut Sim) -> (SessionId, SessionId) {
    let (one, two) = (s.conversation("c1", "x"), s.conversation("c2", "y"));
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c2")]).unwrap();
    (one, two)
}

/// `c1` asks `c2` about a project; the turns of both that did it.
fn ask(s: &mut Sim, one: &SessionId, scope: ConsultScope, project: Option<&str>) -> TurnId {
    s.say("c1", "get a verdict");
    let (turn, _, _) = start(s, one);
    let reply = call(s, one, Some(&turn), consult("c2", scope, project));
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    s.complete(one, &turn, "asked");
    turn
}

/// The guide is given whole once per session, again when its files change and
/// after a compaction; in between only the revision is said.
#[test]
fn a_guide_is_given_once_and_again_when_the_session_lost_it() {
    let (mut s, source) = sim();
    let sid = s.conversation("c1", "x");
    works_for(&mut s, &sid, "alpha");
    let turn = |s: &mut Sim, compacts: bool| {
        s.say("c1", "work");
        let (turn, _, project) = start(s, &sid);
        if compacts {
            let turn = Some(turn.clone());
            s.event(&sid, AdapterEvent::Compacted { turn });
        }
        s.complete(&sid, &turn, "done");
        told(project)
    };
    let first = turn(&mut s, false);
    assert_eq!(first.guide.as_deref(), Some("guide of alpha number 0"));
    assert!(first.status.contains("alpha-0"), "{}", first.status);
    let second = turn(&mut s, false);
    assert_eq!(second.guide, None);
    assert_eq!(second.brief, "brief of alpha number 0");
    // A commit that touches nothing of the guide.
    source.change("alpha", &[]);
    let same = turn(&mut s, false);
    assert_eq!(
        (same.guide, same.revision.as_deref()),
        (None, Some("alpha-1"))
    );
    source.change("alpha", &["NORTE.md"]);
    let changed = turn(&mut s, true);
    assert_eq!(changed.guide.as_deref(), Some("guide of alpha number 2"));
    assert!(changed.status.contains("NORTE.md"), "{}", changed.status);
    let after = turn(&mut s, false);
    assert_eq!(after.guide.as_deref(), Some("guide of alpha number 2"));
}

/// The project is explicit: by id or alias, and an unknown one does nothing.
#[test]
fn an_unknown_project_is_refused_with_the_known_ones() {
    let (mut s, _) = sim();
    let (one, _) = two(&mut s);
    s.say("c1", "get a verdict");
    let (turn, _, project) = start(&mut s, &one);
    assert_eq!(project, None);
    let op = consult("c2", ConsultScope::Arbiter, Some("gamma"));
    for reply in [
        call(&mut s, &one, Some(&turn), op),
        works_for(&mut s, &one, "gamma"),
    ] {
        let ControllerReply::UnknownProject { known, .. } = reply else {
            panic!("{reply:?}");
        };
        assert_eq!(known, ["alpha", "beta"]);
    }
    assert!(s.obs().consultations.is_empty());
    let reply = works_for(&mut s, &one, "ALPHA NET");
    let ControllerReply::Ok { note: Some(n), .. } = reply else {
        panic!("{reply:?}");
    };
    assert!(n.contains("project alpha") && n.contains("beta"), "{n}");
}

/// A consultation carries its project: who is asked works with the guide,
/// and the answer says the revision and that it was current.
#[test]
fn an_answer_says_the_project_and_the_revision_it_was_worked_at() {
    let (mut s, _) = sim();
    let (one, two) = two(&mut s);
    ask(&mut s, &one, ConsultScope::Arbiter, Some("alpha net"));
    let (turn, _, project) = start(&mut s, &two);
    assert!(told(project).guide.is_some());
    let subagents = true;
    let given = turn.clone();
    s.event(
        &two,
        AdapterEvent::ProjectGiven {
            turn: given,
            subagents,
        },
    );
    s.complete(&two, &turn, "it goes");
    let (turn, inputs, project) = start(&mut s, &one);
    let says = "[Project alpha, guide at revision alpha-0: current at its return.]";
    assert!(inputs[0].text.contains("it goes"), "{}", inputs[0].text);
    assert!(inputs[0].text.contains(says), "{}", inputs[0].text);
    // The asker does not work for it: it is told where the guide is, and is
    // not given it.
    let project = told(project);
    assert_eq!((project.id.as_str(), project.guide), ("alpha", None));
    s.complete(&one, &turn, "thanks");
    let c = &s.obs().consultations[0];
    let mark = c.project.as_ref().unwrap();
    assert_eq!(mark.revision.as_deref(), Some("alpha-0"));
}

/// An arbiter asked with no project says so; any other answer does not.
#[test]
fn an_arbiters_answer_with_no_project_says_that_none_was_named() {
    for (scope, says) in [
        (ConsultScope::Arbiter, true),
        (ConsultScope::Conversation, false),
    ] {
        let (mut s, _) = sim();
        let (one, two) = two(&mut s);
        ask(&mut s, &one, scope, None);
        s.serve(&two, "it goes");
        let (_, inputs, _) = start(&mut s, &one);
        let said = inputs[0].text.contains("No project was named");
        assert_eq!(said, says, "{}", inputs[0].text);
    }
}

/// The guide changed while the work ran: the result goes back once for each
/// change, and only what comes after that is delivered.
#[test]
fn a_result_of_an_old_guide_goes_back_before_it_is_delivered() {
    let (mut s, source) = sim();
    let (one, two) = two(&mut s);
    ask(&mut s, &one, ConsultScope::Arbiter, Some("alpha"));
    let (turn, _, _) = start(&mut s, &two);
    source.change("alpha", &["docs/criteria/one.md"]);
    let done = ControllerOp::Report {
        commission: s.obs().consultations[0].id.0.clone(),
        state: ReportState::Done,
        text: "judged".into(),
    };
    call(&mut s, &two, Some(&turn), done);
    s.complete(&two, &turn, "it goes, by the old guide");
    assert!(s.take_prepare(&one).is_none(), "delivered");
    let (turn, inputs, project) = start(&mut s, &two);
    assert_eq!(
        told(project).guide.as_deref(),
        Some("guide of alpha number 1")
    );
    for said in ["held, not delivered", "docs/criteria/one.md", "judge it"] {
        assert!(inputs[0].text.contains(said), "{said}: {}", inputs[0].text);
    }
    s.complete(&two, &turn, "it does not go, by the new one");
    let (_, inputs, _) = start(&mut s, &one);
    let text = &inputs[0].text;
    assert!(text.contains("by the new one"), "{text}");
    assert!(!text.contains("by the old guide"), "{text}");
    assert!(text.contains("alpha-1: current at its return"), "{text}");
    // The report of the first round went with the result it belongs to.
    let c = &s.obs().consultations[0];
    assert_eq!(c.commission.as_ref().unwrap().reports.len(), 1, "{c:?}");
    assert!(!format!("{:?}", c.state).contains("Open"), "{c:?}");
}

/// A guide that changes at each round does not hold a result for ever: it is
/// delivered, marked not current.
#[test]
fn a_guide_that_never_rests_ends_in_a_marked_result() {
    let (mut s, source) = sim();
    let sid = s.conversation("c1", "x");
    works_for(&mut s, &sid, "alpha");
    s.say("c1", "work");
    for round in 0..=REASSESS_MAX {
        assert!(posts(&s, DeliveryKind::Answer).is_empty(), "round {round}");
        let (turn, _, _) = start(&mut s, &sid);
        source.change("alpha", &["NORTE.md"]);
        s.complete(&sid, &turn, &format!("round {round}"));
    }
    assert!(s.take_prepare(&sid).is_none());
    assert_eq!(posts(&s, DeliveryKind::Answer), ["round 2"]);
    let notices = posts(&s, DeliveryKind::Notice).join("\n");
    assert!(notices.contains("NOT CURRENT"), "{notices}");
}

/// A turn that reassesses and is cut loses nothing: the held result is
/// delivered as it stood.
#[test]
fn a_held_result_survives_the_turn_that_reassesses_it() {
    let (mut s, source) = sim();
    let sid = s.conversation("c1", "x");
    works_for(&mut s, &sid, "alpha");
    s.say("c1", "work");
    let (turn, _, _) = start(&mut s, &sid);
    source.change("alpha", &["NORTE.md"]);
    s.complete(&sid, &turn, "the first");
    let (turn, _, _) = start(&mut s, &sid);
    s.outcome(&sid, &turn, TurnResult::Uncertain);
    assert_eq!(posts(&s, DeliveryKind::Answer), ["the first"]);
    let notices = posts(&s, DeliveryKind::Notice).join("\n");
    assert!(notices.contains("NOT CURRENT"), "{notices}");
}

/// A compaction while a request was judged: the guide is given whole again
/// before its result leaves, once.
#[test]
fn a_ruling_made_over_a_compaction_is_checked_against_the_whole_guide() {
    let (mut s, _) = sim();
    let (one, two) = two(&mut s);
    ask(&mut s, &one, ConsultScope::Arbiter, Some("alpha"));
    let compact = |s: &mut Sim, turn: &TurnId| {
        let turn = Some(turn.clone());
        s.event(&two, AdapterEvent::Compacted { turn });
    };
    let (turn, _, _) = start(&mut s, &two);
    compact(&mut s, &turn);
    s.complete(&two, &turn, "from a summary");
    let (turn, inputs, project) = start(&mut s, &two);
    assert!(told(project).guide.is_some());
    assert!(inputs[0].text.contains("compacted"), "{}", inputs[0].text);
    s.complete(&two, &turn, "from the guide");
    let (_, inputs, _) = start(&mut s, &one);
    assert!(inputs[0].text.contains("from the guide"));
}

/// A guide nobody can check never reads as aligned, and holds nothing.
#[test]
fn a_guide_that_cannot_be_checked_is_unverified_and_holds_nothing() {
    let (mut s, source) = sim();
    let sid = s.conversation("c1", "x");
    works_for(&mut s, &sid, "alpha");
    source.away(true);
    s.say("c1", "work");
    let (turn, _, project) = start(&mut s, &sid);
    let project = told(project);
    assert!(project.status.starts_with("UNVERIFIED"), "{project:?}");
    assert!(project.brief.starts_with("UNVERIFIED"), "{project:?}");
    s.complete(&sid, &turn, "done");
    assert_eq!(posts(&s, DeliveryKind::Answer), ["done"]);
    let notices = posts(&s, DeliveryKind::Notice).join("\n");
    assert!(notices.contains("UNVERIFIED"), "{notices}");
    // Nor does a source that does not answer at all.
    s.hold_looks = true;
    s.say("c1", "again");
    assert!(s.take_prepare(&sid).is_none());
    s.advance(LOOK_MAX_MS + 1);
    let (turn, _, project) = start(&mut s, &sid);
    assert_eq!(told(project).guide, None);
    s.complete(&sid, &turn, "done again");
    s.advance(LOOK_MAX_MS + 1);
    assert_eq!(posts(&s, DeliveryKind::Answer), ["done", "done again"]);
}

/// A Stop while a result waits for the look at its guide: the result is not
/// lost, and nothing goes on after it.
#[test]
fn a_stop_does_not_lose_a_result_that_waits_for_a_look() {
    let (mut s, source) = sim();
    let sid = s.conversation("c1", "x");
    works_for(&mut s, &sid, "alpha");
    s.say("c1", "work");
    let (turn, _, _) = start(&mut s, &sid);
    source.change("alpha", &["NORTE.md"]);
    s.hold_looks = true;
    s.complete(&sid, &turn, "done");
    assert!(posts(&s, DeliveryKind::Answer).is_empty());
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    s.look();
    assert_eq!(posts(&s, DeliveryKind::Answer), ["done"]);
    assert!(s.take_prepare(&sid).is_none());
}

/// The process ends while a turn works and the guide changes meanwhile: what
/// the turn finished is compared when it is recovered, and goes back once.
#[test]
fn a_guide_that_changed_over_a_restart_is_seen_at_the_recovery() {
    let dir = std::env::temp_dir().join(format!("core-project-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("core.sqlite");
    let source = Arc::new(Fake::default());
    let (sid, turn, attempt, now) = {
        let mut s = Sim::with(with(&source), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("c1", "x");
        works_for(&mut s, &sid, "alpha");
        s.say("c1", "work");
        let (turn, inputs, _) = start(&mut s, &sid);
        (sid, turn, inputs[0].attempt.clone(), s.now)
    };
    source.change("alpha", &["NORTE.md"]);
    let mut s = Sim::reopen(&path, with(&source), caps(), now + 1_000);
    s.boot_with(
        &sid,
        vec![RecoveredTurn {
            turn,
            attempts: vec![(attempt, SteerAck::Incorporated)],
            outcome: Some(TurnResult::Completed {
                parts: vec![ResultPart {
                    text: "before the restart".into(),
                    audience: None,
                }],
                files: Vec::new(),
            }),
            stopped_early: None,
            given: None,
        }],
    );
    assert!(posts(&s, DeliveryKind::Answer).is_empty());
    let (turn, inputs, project) = start(&mut s, &sid);
    assert_eq!(
        told(project).guide.as_deref(),
        Some("guide of alpha number 1")
    );
    assert!(inputs[0].text.contains("NORTE.md"), "{}", inputs[0].text);
    s.complete(&sid, &turn, "after it");
    assert_eq!(posts(&s, DeliveryKind::Answer), ["after it"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// One turn is for one project: requests about two are served apart.
#[test]
fn requests_about_two_projects_are_never_one_turn() {
    let (mut s, _) = sim();
    let (one, two) = two(&mut s);
    s.say("c1", "get verdicts");
    let (turn, _, _) = start(&mut s, &one);
    s.say("c2", "wait");
    let (busy, _, _) = start(&mut s, &two);
    for project in ["alpha", "beta"] {
        let op = consult("c2", ConsultScope::Conversation, Some(project));
        call(&mut s, &one, Some(&turn), op);
    }
    s.complete(&two, &busy, "waited");
    let mut seen = Vec::new();
    for _ in 0..2 {
        let (turn, inputs, project) = start(&mut s, &two);
        assert_eq!(inputs.len(), 1);
        seen.push(told(project).id);
        s.complete(&two, &turn, "it goes");
    }
    assert_eq!(seen, ["alpha", "beta"]);
}

/// A harness that cannot give the guide to its own subagents is said.
#[test]
fn a_harness_that_does_not_give_its_subagents_the_guide_is_told() {
    let (mut s, _) = sim();
    let (one, two) = two(&mut s);
    ask(&mut s, &one, ConsultScope::Arbiter, Some("alpha"));
    let (turn, _, _) = start(&mut s, &two);
    let subagents = false;
    let of = turn.clone();
    s.event(
        &two,
        AdapterEvent::ProjectGiven {
            turn: of,
            subagents,
        },
    );
    s.complete(&two, &turn, "it goes");
    let (_, inputs, _) = start(&mut s, &one);
    let text = &inputs[0].text;
    assert!(
        text.contains("did not give the guide to its own subagents"),
        "{text}"
    );
}

/// A project reached through another entry names itself in the request's
/// first line, whatever engine carries it.
#[test]
fn a_request_that_leaves_this_core_names_its_project() {
    let source = Arc::new(Fake::default());
    let outside = CoreConfig {
        outside_consult: true,
        ..with(&source)
    };
    let mut s = Sim::with(outside, Store::memory().unwrap(), caps());
    let one = s.conversation("c1", "x");
    s.say("c1", "get a verdict");
    let (turn, _, _) = start(&mut s, &one);
    let op = consult("Elsewhere", ConsultScope::Arbiter, Some("alpha"));
    call(&mut s, &one, Some(&turn), op);
    let asked = s.obs().consultations.remove(0);
    assert_eq!(
        daimon_core::project::asked_about(&asked.question),
        Some("alpha")
    );
    assert!(asked.question.ends_with("judge it"));
}
