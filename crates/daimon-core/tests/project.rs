//! The project travels with the work (#1914): who is given a project's
//! guide, when, at which revision, and what a result says of it.

mod common;
#[path = "common/place.rs"]
mod place;

use std::sync::{Arc, Mutex};

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, Capabilities, ContinuationDecision, ControllerOp, ControllerReply,
    ProjectContext, RecoveredTurn, Request, SteerAck, TurnInput,
};
use daimon_core::direction::{Direction, DirectionFile};
use daimon_core::engine::LOOK_MAX_MS;
use daimon_core::ids::{RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    Author, ConsultScope, DeliveryKind, InterruptCause, ProjectState, ReportState, Restoration,
    RestoreCause, RestoreRoute, ResultPart, Surface, TurnProject, TurnResult, Visibility,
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
    let call = RequestId::new(format!("k{:?}", s.t()));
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

/// The revision the return with these words carries.
fn given_at(s: &Sim, words: &str) -> Option<String> {
    let all = s.obs().originals;
    let mut all = all
        .into_iter()
        .filter(|o| matches!(o.author, Author::Conversation { .. }) && o.conversation == c("c1"));
    let one = all.find(|o| o.text.contains(words));
    one.expect("a return").project?.revision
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
    assert_eq!(second.brief.as_deref(), Some("brief of alpha number 0"));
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
    assert_eq!(given_at(&s, "it goes").as_deref(), Some("alpha-0"));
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

/// So does one that has a project of its own: it judged by that one's guide,
/// which nobody named.
#[test]
fn an_arbiter_with_its_own_project_says_that_none_was_named() {
    for (named, says) in [(None, true), (Some("alpha"), false)] {
        let (mut s, _) = sim();
        let (one, two) = two(&mut s);
        works_for(&mut s, &two, "alpha");
        ask(&mut s, &one, ConsultScope::Arbiter, named);
        s.serve(&two, "it goes");
        let (_, inputs, _) = start(&mut s, &one);
        let text = &inputs[0].text;
        assert!(text.contains("[Project alpha, guide at"), "{text}");
        assert_eq!(text.contains("No project was named"), says, "{text}");
    }
}

/// The guide changed while the work ran: the result is delivered once, as it
/// is, and says so with the files. Who asked decides whether to ask again.
#[test]
fn a_result_of_an_old_guide_is_delivered_once_and_says_so() {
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
    assert!(s.take_prepare(&two).is_none(), "nothing is worked on again");
    let (_, inputs, _) = start(&mut s, &one);
    let text = &inputs[0].text;
    for said in [
        "by the old guide",
        "guide at revision alpha-0: NOT CURRENT",
        "alpha-1 (docs/criteria/one.md)",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
    let c = &s.obs().consultations[0];
    assert_eq!(c.commission.as_ref().unwrap().reports.len(), 1, "{c:?}");
    assert!(!format!("{:?}", c.state).contains("Open"), "{c:?}");
}

/// A turn that reported and was then cut says the same of its project: the
/// report goes out by itself, with the revision, and as not compared.
#[test]
fn a_report_of_a_cut_turn_keeps_its_revision() {
    for lost in [false, true] {
        let (mut s, source) = sim();
        let (one, two) = two(&mut s);
        ask(&mut s, &one, ConsultScope::Arbiter, Some("alpha"));
        let (turn, _, _) = start(&mut s, &two);
        source.change("alpha", &["NORTE.md"]);
        let done = ControllerOp::Report {
            commission: String::new(),
            state: ReportState::Done,
            text: "judged".into(),
        };
        call(&mut s, &two, Some(&turn), done);
        let end = if lost {
            TurnResult::Uncertain
        } else {
            TurnResult::interrupted(InterruptCause::Requested)
        };
        s.outcome(&two, &turn, end);
        let (_, inputs, _) = start(&mut s, &one);
        let text = &inputs[0].text;
        for said in ["judged", "guide at revision alpha-0: UNVERIFIED"] {
            assert!(text.contains(said), "{said}: {text}");
        }
        assert_eq!(given_at(&s, "judged").as_deref(), Some("alpha-0"));
        assert!(s.take_prepare(&two).is_none(), "nothing is worked on again");
    }
}

/// Nor does a report made outside the turn that served the request read as
/// if it had been compared.
#[test]
fn a_report_apart_from_its_turn_is_unverified() {
    let (mut s, _) = sim();
    let (one, two) = two(&mut s);
    ask(&mut s, &one, ConsultScope::Conversation, Some("alpha"));
    s.serve(&two, "later");
    let (turn, _, _) = start(&mut s, &one);
    s.complete(&one, &turn, "fine");
    let done = ControllerOp::Report {
        commission: s.obs().consultations[0].id.0.clone(),
        state: ReportState::Done,
        text: "judged".into(),
    };
    call(&mut s, &two, None, done);
    let (_, inputs, _) = start(&mut s, &one);
    let text = &inputs[0].text;
    assert!(text.contains("judged"), "{text}");
    assert!(text.contains("[Project alpha: UNVERIFIED"), "{text}");
}

/// A file can be the whole answer: its person is told as well, and once when
/// there are words too.
#[test]
fn an_answer_of_files_alone_is_told_as_not_current() {
    for text in ["", "Here it is"] {
        let mut p = place::place();
        let source = Arc::new(Fake::default());
        let settings = CoreConfig {
            projects: Some(source.clone()),
            ..place::settings(p.dir.path())
        };
        let path = p.dir.path().join("core.sqlite");
        p.s = Sim::reopen(&path, settings, caps(), p.s.now);
        let sid = p.sid.clone();
        p.s.boot(&sid);
        works_for(&mut p.s, &sid, "alpha");
        p.s.say("a", "make it");
        let (turn, _, _) = start(&mut p.s, &sid);
        source.change("alpha", &["NORTE.md"]);
        let file = place::file_at(&p.ws().join("m.glb"), b"a model");
        p.s.outcome(&sid, &turn, place::done(text, vec![file]));
        assert_eq!(posts(&p.s, DeliveryKind::File), ["m.glb"]);
        let notices = posts(&p.s, DeliveryKind::Notice);
        assert_eq!(notices.len(), 1, "{text}: {notices:?}");
        assert!(notices[0].contains("NOT CURRENT"), "{notices:?}");
    }
}

/// A Stop with no turn running answers at once a request to continue that
/// waits for a look.
#[test]
fn a_stop_refuses_a_continuation_that_waits_for_a_look() {
    let (mut s, _) = sim();
    let sid = s.conversation("c1", "x");
    works_for(&mut s, &sid, "alpha");
    s.say("c1", "work");
    let (turn, _, _) = start(&mut s, &sid);
    let goal = ControllerOp::GoalSet {
        objective: "finish".into(),
    };
    call(&mut s, &sid, Some(&turn), goal);
    s.complete(&sid, &turn, "begun");
    s.hold_looks = true;
    let goal_revision = s.obs().goals[0].revision;
    let request = RequestId::new("r");
    s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request,
            goal_revision,
        },
    );
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let answer = s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }));
    let Some(Request::Continuation { decision, .. }) = answer else {
        panic!("no answer");
    };
    assert!(
        matches!(decision, ContinuationDecision::Refuse { .. }),
        "{decision:?}"
    );
}

/// A person gets the answer once too, and one notice that it is not current.
#[test]
fn a_person_is_told_that_an_answer_is_not_current() {
    let (mut s, source) = sim();
    let sid = s.conversation("c1", "x");
    works_for(&mut s, &sid, "alpha");
    s.say("c1", "work");
    let (turn, _, _) = start(&mut s, &sid);
    source.change("alpha", &["NORTE.md"]);
    s.complete(&sid, &turn, "done");
    assert!(s.take_prepare(&sid).is_none());
    assert_eq!(posts(&s, DeliveryKind::Answer), ["done"]);
    let notices = posts(&s, DeliveryKind::Notice);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("NOT CURRENT"), "{notices:?}");
}

/// A turn over a compaction says it, and the next one has the guide again.
#[test]
fn a_ruling_made_over_a_compaction_says_so() {
    let (mut s, _) = sim();
    let (one, two) = two(&mut s);
    ask(&mut s, &one, ConsultScope::Arbiter, Some("alpha"));
    let (turn, _, _) = start(&mut s, &two);
    let of = Some(turn.clone());
    s.event(&two, AdapterEvent::Compacted { turn: of });
    s.complete(&two, &turn, "from a summary");
    let (turn, inputs, _) = start(&mut s, &one);
    let text = &inputs[0].text;
    assert!(text.contains("from a summary"), "{text}");
    assert!(
        text.contains("context was compacted while it worked"),
        "{text}"
    );
    s.complete(&one, &turn, "thanks");
    ask(&mut s, &one, ConsultScope::Arbiter, Some("alpha"));
    let (_, _, project) = start(&mut s, &two);
    assert!(told(project).guide.is_some());
}

/// Every way an event that waits for a look is let go: the look, its time
/// limit, a stop, the end of the worker. The result goes out with each, and
/// what the worker said after it is not lost.
#[test]
fn whatever_waits_for_a_look_is_let_go() {
    type Way = (&'static str, fn(&mut Sim, &SessionId), &'static str);
    let ways: [Way; 4] = [
        ("look", |s, _| s.look(), ""),
        ("time", |s, _| s.advance(LOOK_MAX_MS + 1), "UNVERIFIED"),
        (
            "stop",
            |s, _| {
                let t = s.t();
                s.core.stop(t, &c("c1"), &human()).unwrap();
                s.drain();
            },
            "UNVERIFIED",
        ),
        ("exit", |s, sid| s.exit(sid), "UNVERIFIED"),
    ];
    for (way, let_go, says) in ways {
        let (mut s, _) = sim();
        let sid = s.conversation("c1", "x");
        works_for(&mut s, &sid, "alpha");
        s.say("c1", "work");
        let (turn, _, _) = start(&mut s, &sid);
        s.hold_looks = true;
        s.complete(&sid, &turn, "done");
        let path = "/kept/transcript".to_string();
        s.event(&sid, AdapterEvent::Transcript { path });
        assert!(posts(&s, DeliveryKind::Answer).is_empty(), "{way}");
        let_go(&mut s, &sid);
        assert_eq!(posts(&s, DeliveryKind::Answer), ["done"], "{way}");
        let notices = posts(&s, DeliveryKind::Notice).join("\n");
        assert!(notices.contains(says), "{way}: {notices}");
        assert_eq!(notices.contains("UNVERIFIED"), !says.is_empty(), "{way}");
        // Whatever was asked meanwhile, nothing comes twice.
        s.hold_looks = false;
        s.look();
        s.advance(LOOK_MAX_MS + 1);
        assert_eq!(posts(&s, DeliveryKind::Answer), ["done"], "{way}");
    }
}

/// The worker ends while its request to continue waits for a look: that ends
/// the wait, and the goal goes on in the next worker. The same request with
/// a source that never answers is granted at the time limit.
#[test]
fn a_continuation_that_waits_for_a_look_ends_with_its_worker_or_its_time() {
    for exits in [true, false] {
        let (mut s, _) = sim();
        let sid = s.conversation("c1", "x");
        works_for(&mut s, &sid, "alpha");
        s.say("c1", "work");
        let (turn, _, _) = start(&mut s, &sid);
        let objective = "finish".into();
        call(
            &mut s,
            &sid,
            Some(&turn),
            ControllerOp::GoalSet { objective },
        );
        s.complete(&sid, &turn, "begun");
        s.hold_looks = true;
        let goal_revision = s.obs().goals[0].revision;
        s.event(
            &sid,
            AdapterEvent::ContinuationRequest {
                request: RequestId::new("r"),
                goal_revision,
            },
        );
        let answered = |s: &mut Sim| {
            s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }))
                .is_some()
        };
        assert!(!answered(&mut s));
        if exits {
            s.exit(&sid);
            assert!(!answered(&mut s), "nobody is left to answer");
            s.hold_looks = false;
            s.boot(&sid);
            s.look();
            s.advance(LOOK_MAX_MS + 1);
            assert!(s.take_core_continuation(&sid).is_some());
        } else {
            s.advance(LOOK_MAX_MS + 1);
            assert!(answered(&mut s));
        }
    }
}

/// A guide counts as given only when the session got it: work that came back
/// about a project names its revision and gives nothing, and a turn that was
/// lost before the harness took it gave nothing either.
#[test]
fn a_guide_is_given_only_when_the_session_got_it() {
    let (mut s, source) = sim();
    let (one, two) = two(&mut s);
    works_for(&mut s, &one, "alpha");
    s.say("c1", "work");
    let (turn, _, project) = start(&mut s, &one);
    assert!(told(project).guide.is_some());
    s.complete(&one, &turn, "done");
    works_for(&mut s, &one, "beta");
    source.change("alpha", &["NORTE.md"]);
    ask(&mut s, &one, ConsultScope::Arbiter, Some("alpha"));
    s.serve(&two, "it goes");
    let (turn, _, project) = start(&mut s, &one);
    let project = told(project);
    // The turn is of the project that asked; the other is told apart.
    assert_eq!(project.id, "beta");
    assert_eq!(project.guide, None);
    assert!(project.status.contains("Project alpha: "), "{project:?}");
    s.complete(&one, &turn, "thanks");
    works_for(&mut s, &one, "alpha");
    let again = |s: &mut Sim| {
        s.say("c1", "work again");
        let sent = s.sent.iter().find_map(|(of, r)| match r {
            Request::Prepare { project, .. } if of == &one => project.clone(),
            _ => None,
        });
        told(sent.map(|p| *p)).guide
    };
    let whole = Some("guide of alpha number 1".to_string());
    assert_eq!(again(&mut s), whole);
    // That turn is lost before the harness took anything of it.
    let (turn, _) = s.take_prepare(&one).unwrap();
    let of = turn.clone();
    s.event(&one, AdapterEvent::Prepared { turn: of });
    s.outcome(&one, &turn, TurnResult::Uncertain);
    s.exit(&one);
    s.boot(&one);
    assert_eq!(again(&mut s), whole);
}

/// A message enters a running turn only for the same project: neither after
/// the conversation's changed nor into a turn that has none.
#[test]
fn a_steer_never_crosses_projects() {
    for (before, after, joins) in [
        (Some("alpha"), Some("beta"), false),
        (Some("alpha"), None, false),
        (None, Some("alpha"), false),
        (Some("alpha"), Some("alpha"), true),
        (None, None, true),
    ] {
        let (mut s, _) = sim();
        let sid = s.conversation("c1", "x");
        let set = |s: &mut Sim, project: Option<&str>| {
            let op = ControllerOp::Project {
                set: project.map(Into::into),
                clear: project.is_none(),
            };
            call(s, &sid, None, op);
        };
        set(&mut s, before);
        s.say("c1", "work");
        let (turn, _, _) = start(&mut s, &sid);
        set(&mut s, after);
        s.say("c1", "and this");
        let steered = s.take_request(&sid, |r| matches!(r, Request::Steer { .. }));
        assert_eq!(steered.is_some(), joins, "{before:?} to {after:?}");
        if !joins {
            s.complete(&sid, &turn, "done");
            let (_, inputs, project) = start(&mut s, &sid);
            assert!(inputs[0].text.contains("and this"));
            assert_eq!(project.map(|p| p.id).as_deref(), after);
        }
    }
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
    assert!(
        project
            .brief
            .as_ref()
            .is_some_and(|b| b.starts_with("UNVERIFIED")),
        "{project:?}"
    );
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
/// the turn finished is compared when it is recovered, and delivered so.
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
    assert_eq!(posts(&s, DeliveryKind::Answer), ["before the restart"]);
    let notices = posts(&s, DeliveryKind::Notice).join("\n");
    assert!(notices.contains("NOT CURRENT"), "{notices}");
    assert!(s.take_prepare(&sid).is_none());
    s.say("c1", "go on");
    let (_, _, project) = start(&mut s, &sid);
    assert_eq!(
        told(project).guide.as_deref(),
        Some("guide of alpha number 1")
    );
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

/// How the guide stands when the work ends, and what is said of it then.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stands {
    Same,
    Changed,
    Unreadable,
}

impl Stands {
    const ALL: [Self; 3] = [Self::Same, Self::Changed, Self::Unreadable];

    fn becomes(self, source: &Fake) {
        match self {
            Self::Same => {}
            Self::Changed => source.change("alpha", &["NORTE.md"]),
            Self::Unreadable => source.away(true),
        }
    }

    fn says(self) -> &'static str {
        match self {
            Self::Same => "current at its return",
            Self::Changed => "NOT CURRENT",
            Self::Unreadable => "UNVERIFIED",
        }
    }
}

/// A conversation in a real directory that works for alpha; with `goal`, in
/// a continuation of its goal, else in a turn a person asked for.
fn working(goal: bool) -> (place::Place, Arc<Fake>, TurnId) {
    let mut p = place::place();
    let source = Arc::new(Fake::default());
    let settings = CoreConfig {
        projects: Some(source.clone()),
        turn_deadline_ms: 10 * LOOK_MAX_MS,
        ..place::settings(p.dir.path())
    };
    let path = p.dir.path().join("core.sqlite");
    p.s = Sim::reopen(&path, settings, caps(), p.s.now);
    let sid = p.sid.clone();
    p.s.boot(&sid);
    works_for(&mut p.s, &sid, "alpha");
    p.s.say("a", "make it");
    let (turn, _, _) = start(&mut p.s, &sid);
    if !goal {
        return (p, source, turn);
    }
    let objective = "finish".into();
    let set = ControllerOp::GoalSet { objective };
    call(&mut p.s, &sid, Some(&turn), set);
    p.s.complete(&sid, &turn, "begun");
    let goal_revision = p.s.obs().goals[0].revision;
    let request = RequestId::new("r");
    p.s.event(
        &sid,
        AdapterEvent::ContinuationRequest {
            request,
            goal_revision,
        },
    );
    let answer =
        p.s.take_request(&sid, |r| matches!(r, Request::Continuation { .. }));
    let Some(Request::Continuation {
        decision: ContinuationDecision::Continue { turn, .. },
        ..
    }) = answer
    else {
        panic!("not continued: {answer:?}");
    };
    (p, source, turn)
}

/// Whatever leaves for a person, by its class, and however the guide stands:
/// one notice for each work that is not known to be current, none else.
#[test]
fn every_work_for_a_person_is_told_once_how_its_guide_stands() {
    for stands in Stands::ALL {
        for goal in [false, true] {
            for (text, file) in [("done", false), ("", true), ("done", true)] {
                let (mut p, source, turn) = working(goal);
                stands.becomes(&source);
                let files = file.then(|| place::file_at(&p.ws().join("m.glb"), b"a model"));
                let sid = p.sid.clone();
                let result = place::done(text, files.into_iter().collect());
                p.s.outcome(&sid, &turn, result);
                let case = format!("{stands:?} goal {goal} text {text:?} file {file}");
                let given = posts(&p.s, DeliveryKind::File).len();
                assert_eq!(given, usize::from(file), "{case}");
                let words = posts(&p.s, DeliveryKind::Answer);
                assert_eq!(words.contains(&"done".into()), !text.is_empty(), "{case}");
                let mut notices = posts(&p.s, DeliveryKind::Notice);
                notices.retain(|n| n.contains("[Project"));
                let due = usize::from(stands != Stands::Same);
                assert_eq!(notices.len(), due, "{case}: {notices:?}");
                assert!(notices.iter().all(|n| n.contains(stands.says())), "{case}");
            }
        }
        // Text written outside any turn: no revision answers for it.
        let (mut p, source, turn) = working(false);
        let sid = p.sid.clone();
        p.s.complete(&sid, &turn, "left it running");
        stands.becomes(&source);
        for _ in 0..2 {
            let late = AdapterEvent::LateText {
                id: "l1".into(),
                turn: Some(turn.clone()),
                text: "the report".into(),
            };
            p.s.event(&sid, late);
        }
        let answers = posts(&p.s, DeliveryKind::Answer);
        assert_eq!(answers, ["left it running", "the report"]);
        let notices = posts(&p.s, DeliveryKind::Notice);
        assert_eq!(notices.len(), 1, "{stands:?}: {notices:?}");
        assert!(notices[0].contains("UNVERIFIED: it was written outside any turn"));
        // What a turn cut at its deadline wrote.
        let (mut p, source, turn) = working(false);
        let sid = p.sid.clone();
        stands.becomes(&source);
        p.s.advance(11 * LOOK_MAX_MS);
        let parts = vec![ResultPart {
            text: "half of it".into(),
            audience: None,
        }];
        let cause = InterruptCause::Requested;
        p.s.outcome(&sid, &turn, TurnResult::Interrupted { cause, parts });
        assert_eq!(posts(&p.s, DeliveryKind::Answer), ["half of it"]);
        let mut notices = posts(&p.s, DeliveryKind::Notice);
        notices.retain(|n| n.contains("[Project"));
        assert_eq!(notices.len(), 1, "{stands:?}: {notices:?}");
        assert!(notices[0].contains("UNVERIFIED"), "{notices:?}");
    }
}

/// The same of what returns to another conversation: it is said in its text,
/// and its mark has the revision only where a turn answers for it.
#[test]
fn every_return_says_where_it_comes_from() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Way {
        Answer,
        WithReport,
        ReportOfACut,
        Apart,
        ApartAfterAnAnswer,
    }
    let report = |s: &Sim, text: &str| ControllerOp::Report {
        commission: s.obs().consultations[0].id.0.clone(),
        state: ReportState::Done,
        text: text.into(),
    };
    for stands in Stands::ALL {
        for way in [
            Way::Answer,
            Way::WithReport,
            Way::ReportOfACut,
            Way::Apart,
            Way::ApartAfterAnAnswer,
        ] {
            let case = format!("{stands:?} {way:?}");
            let (mut s, source) = sim();
            let (one, two) = two(&mut s);
            ask(&mut s, &one, ConsultScope::Conversation, Some("alpha"));
            let (turn, _, _) = start(&mut s, &two);
            if way == Way::ApartAfterAnAnswer {
                s.complete(&two, &turn, "first word");
                let (back, _, _) = start(&mut s, &one);
                s.complete(&one, &back, "fine");
            } else if way == Way::Apart {
                let cut = TurnResult::interrupted(InterruptCause::Requested);
                s.outcome(&two, &turn, cut);
            }
            stands.becomes(&source);
            let done = report(&s, "judged");
            match way {
                Way::Answer => s.complete(&two, &turn, "judged"),
                Way::WithReport => {
                    call(&mut s, &two, Some(&turn), done);
                    s.complete(&two, &turn, "it goes");
                }
                Way::ReportOfACut => {
                    call(&mut s, &two, Some(&turn), done);
                    let cut = TurnResult::interrupted(InterruptCause::Requested);
                    s.outcome(&two, &turn, cut);
                }
                Way::Apart | Way::ApartAfterAnAnswer => {
                    call(&mut s, &two, None, done);
                }
            }
            let of_a_turn = !matches!(way, Way::Apart | Way::ApartAfterAnAnswer);
            let compared = matches!(way, Way::Answer | Way::WithReport);
            let revision = of_a_turn.then_some("alpha-0");
            assert_eq!(given_at(&s, "judged").as_deref(), revision, "{case}");
            let (_, inputs, context) = start(&mut s, &one);
            let text = &inputs[0].text;
            assert_eq!(text.matches("[Project").count(), 1, "{case}: {text}");
            let says = if compared {
                stands.says()
            } else {
                "UNVERIFIED"
            };
            assert!(text.contains(says), "{case}: {text}");
            assert_eq!(text.contains("alpha-0"), of_a_turn, "{case}: {text}");
            // What its receiver is told compares no revision nobody gave.
            let status = told(context).status;
            if stands == Stands::Changed {
                assert!(status.contains("alpha-1"), "{case}: {status}");
                assert_eq!(status.contains("alpha-0"), of_a_turn, "{case}: {status}");
            }
            // An earlier return keeps what it said.
            if way == Way::ApartAfterAnAnswer {
                assert_eq!(given_at(&s, "first word").as_deref(), Some("alpha-0"));
            }
        }
    }
}

/// What a person is shown of a blocked commission is cut, and never what is
/// said of its guide, which goes before it: with a project named or without.
#[test]
fn a_long_word_of_a_blocked_commission_keeps_its_provenance() {
    for named in [Some("alpha"), None] {
        let (mut s, source) = sim();
        let (one, two) = two(&mut s);
        works_for(&mut s, &two, "alpha");
        ask(&mut s, &one, ConsultScope::Conversation, named);
        let (turn, _, _) = start(&mut s, &two);
        source.change("alpha", &["NORTE.md"]);
        let blocked = ControllerOp::Report {
            commission: String::new(),
            state: ReportState::Blocked,
            text: "no way ".repeat(400),
        };
        call(&mut s, &two, Some(&turn), blocked);
        s.complete(&two, &turn, "");
        let shown = posts(&s, DeliveryKind::Notice).join("\n");
        assert!(shown.contains("no way") && shown.len() < 2_000, "{shown}");
        let warning = shown.find("NOT CURRENT").expect("the warning");
        assert!(Some(warning) < shown.find("no way"), "{shown}");
        assert!(shown.contains("(NORTE.md)"), "{shown}");
    }
}

/// Review of #1924: whoever asked says themselves that it is blocked, outside
/// any turn that serves it. Those words have no turn, so no revision.
#[test]
fn a_blocked_word_of_whoever_asked_is_unverified() {
    let (mut s, _) = sim();
    let (one, two) = two(&mut s);
    ask(&mut s, &one, ConsultScope::Conversation, Some("alpha"));
    let (turn, _, _) = start(&mut s, &two);
    let blocked = ControllerOp::Report {
        commission: s.obs().consultations[0].id.0.clone(),
        state: ReportState::Blocked,
        text: "the bench gave 42".into(),
    };
    call(&mut s, &one, None, blocked);
    let shown = posts(&s, DeliveryKind::Notice).join("\n");
    assert!(shown.contains("the bench gave 42"), "{shown}");
    let says =
        "[Project alpha: UNVERIFIED: it was reported apart from the turn that worked on it.]";
    assert_eq!(shown.matches(says).count(), 1, "{shown}");
    assert!(!shown.contains("revision"), "{shown}");
    s.complete(&two, &turn, "done");
}

/// So are those words cut where they are long, as any other's, and what is
/// said of them goes whole before them.
#[test]
fn a_long_blocked_word_of_whoever_asked_is_cut() {
    let (mut s, _) = sim();
    let (one, _) = two(&mut s);
    ask(&mut s, &one, ConsultScope::Conversation, Some("alpha"));
    let blocked = ControllerOp::Report {
        commission: s.obs().consultations[0].id.0.clone(),
        state: ReportState::Blocked,
        text: "x".repeat(12_000),
    };
    call(&mut s, &one, None, blocked);
    let shown = posts(&s, DeliveryKind::Notice);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].matches('x').count(), 1_000, "{shown:?}");
    assert!(shown[0].find("UNVERIFIED") < shown[0].find("xxx"));
}

/// A warning longer than a message of Telegram goes in parts, whole and once.
#[test]
fn a_warning_longer_than_a_message_goes_in_parts() {
    let (mut p, source, turn) = working(false);
    let files: Vec<String> = (0..20).map(|n| format!("{n:0>200}")).collect();
    let names: Vec<&str> = files.iter().map(String::as_str).collect();
    source.change("alpha", &names);
    let file = place::file_at(&p.ws().join("m.glb"), b"a model");
    let sid = p.sid.clone();
    p.s.outcome(&sid, &turn, place::done("done", vec![file]));
    let mut all = p.s.obs().deliveries;
    all.retain(|d| d.kind == DeliveryKind::Notice);
    all.sort_by_key(|d| d.part);
    let whole: String = all.iter().map(|d| d.text.as_str()).collect();
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all.iter().all(|d| d.text.encode_utf16().count() <= 4_096));
    assert!(all.iter().all(|d| d.turn.as_ref() == Some(&turn)));
    assert_eq!(whole.matches("NOT CURRENT").count(), 1, "{whole}");
    assert!(files.iter().all(|f| whole.contains(f)), "{whole}");
    assert!(whole.starts_with("[Project alpha") && whole.ends_with(']'));
}

/// The project of a conversation's last turn, as it was recorded.
fn last_turn(s: &Sim, conv: &str) -> Option<TurnProject> {
    let mut all = s.obs().turns;
    all.retain(|t| t.conversation == c(conv));
    all.pop().expect("a turn").project.map(|p| *p)
}

fn warnings(s: &Sim) -> Vec<String> {
    let mut all = posts(s, DeliveryKind::Notice);
    all.retain(|n| n.contains("[Project"));
    all
}

/// A turn belongs to the request it answers: the project is the one of the
/// work that asked, fixed when the request left. Whoever answers works for
/// another one, named or not, and that is told apart. The guide of the asker
/// changed meanwhile: the person is told, once.
#[test]
fn an_answer_returns_to_the_project_of_the_work_that_asked() {
    for named in [None, Some("alpha")] {
        for early in [true, false] {
            let case = format!("named {named:?} early {early}");
            let (mut s, source) = sim();
            let (one, two) = two(&mut s);
            works_for(&mut s, &one, "beta");
            works_for(&mut s, &two, "alpha");
            s.say("c1", "is beta fine?");
            let (turn, _, _) = start(&mut s, &one);
            let scope = ConsultScope::Conversation;
            call(&mut s, &one, Some(&turn), consult("c2", scope, named));
            if early {
                source.change("beta", &["NORTE.md"]);
            }
            s.complete(&one, &turn, "asked");
            if !early {
                source.change("beta", &["NORTE.md"]);
            }
            // What the conversation works for later changes nothing of it.
            works_for(&mut s, &one, "alpha");
            s.serve(&two, "alpha says yes");
            let (turn, inputs, context) = start(&mut s, &one);
            let text = &inputs[0].text;
            assert!(text.contains("[Project alpha, guide at"), "{case}: {text}");
            let context = told(context);
            assert_eq!(context.id, "beta", "{case}");
            assert_eq!(context.guide.as_deref(), Some("guide of beta number 1"));
            assert!(context.status.contains("Project alpha: "), "{case}");
            assert_eq!(warnings(&s), Vec::<String>::new(), "{case}");
            s.complete(&one, &turn, "beta is fine");
            let of = last_turn(&s, "c1").expect("a project");
            let at = (of.id.as_str(), of.revision.as_deref(), of.given);
            assert_eq!(at, ("beta", Some("beta-1"), true), "{case}");
            let said = warnings(&s);
            assert_eq!(said.len(), 1, "{case}: {said:?}");
            for says in ["[Project beta", "NOT CURRENT", "beta-0", "(NORTE.md)"] {
                assert!(said[0].contains(says), "{case} {says}: {said:?}");
            }
            assert!(!said[0].contains("alpha"), "{case}: {said:?}");
        }
    }
}

/// Answers of two projects are read in one turn, of the project that asked:
/// each says its own, and one that is no longer current is told so.
#[test]
fn a_batch_of_answers_of_two_projects_is_one_turn_of_who_asked() {
    let source = Arc::new(Fake::default());
    let waits = Capabilities {
        steer: false,
        ..caps()
    };
    let mut s = Sim::with(with(&source), Store::memory().unwrap(), waits);
    let (one, two) = (s.conversation("c1", "x"), s.conversation("c2", "y"));
    let three = s.conversation("c3", "z");
    let t = s.t();
    let reach = vec![c("c2"), c("c3")];
    s.core.set_reachable(t, &c("c1"), reach).unwrap();
    works_for(&mut s, &one, "beta");
    s.say("c1", "ask both");
    let (turn, _, _) = start(&mut s, &one);
    for (to, about) in [("c2", "alpha"), ("c3", "beta")] {
        let op = consult(to, ConsultScope::Conversation, Some(about));
        let reply = call(&mut s, &one, Some(&turn), op);
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    }
    s.serve(&two, "alpha says yes");
    s.serve(&three, "beta says yes");
    source.change("alpha", &["PLAN.md"]);
    s.complete(&one, &turn, "asked");
    let (turn, inputs, context) = start(&mut s, &one);
    assert_eq!(inputs.len(), 2, "{inputs:?}");
    let context = told(context);
    assert_eq!(context.id, "beta");
    let brief = context.brief.as_deref();
    assert!(
        brief.is_some_and(|b| b.contains("beta") && !b.contains("alpha")),
        "{brief:?}"
    );
    let stale = context.status.lines().find(|l| l.contains("NOT CURRENT"));
    let stale = stale.expect("the stale one is told");
    assert!(stale.starts_with("Project alpha: ") && stale.contains("PLAN.md"));
    s.complete(&one, &turn, "both fine");
    let of = last_turn(&s, "c1").expect("a project");
    assert_eq!((of.id.as_str(), of.given), ("beta", true));
    assert_eq!(of.at_return, Some(ProjectState::Current));
    assert_eq!(warnings(&s), Vec::<String>::new());
}

/// Work with no project stays so whoever answers it, and one with a project
/// keeps it when whoever answers has none.
#[test]
fn an_answer_gives_no_project_to_work_that_has_none() {
    for (asker, executor) in [(None, Some("alpha")), (Some("beta"), None), (None, None)] {
        let case = format!("{asker:?} asks {executor:?}");
        let (mut s, source) = sim();
        let (one, two) = two(&mut s);
        for (sid, project) in [(&one, asker), (&two, executor)] {
            if let Some(project) = project {
                works_for(&mut s, sid, project);
            }
        }
        ask(&mut s, &one, ConsultScope::Conversation, None);
        s.serve(&two, "it goes");
        source.change("alpha", &["NORTE.md"]);
        let (turn, _, context) = start(&mut s, &one);
        let own = context.filter(|p| p.brief.is_some()).map(|p| p.id);
        assert_eq!(own.as_deref(), asker, "{case}");
        s.complete(&one, &turn, "fine");
        let of = last_turn(&s, "c1").map(|p| p.id);
        assert_eq!(of.as_deref(), asker, "{case}");
        assert_eq!(warnings(&s), Vec::<String>::new(), "{case}");
    }
}

/// What the harness is given as the turn's own comes from what the record says
/// it works for: of any other project it is told in words, and its subagents
/// are given nothing of it.
#[test]
fn the_harness_is_given_as_its_own_only_the_project_of_the_turn() {
    for own in [None, Some("beta")] {
        for back in [&[][..], &["alpha"], &["alpha", "beta"]] {
            let case = format!("{own:?}, back from {back:?}");
            let source = Arc::new(Fake::default());
            let waits = Capabilities {
                steer: false,
                ..caps()
            };
            let mut s = Sim::with(with(&source), Store::memory().unwrap(), waits);
            let one = s.conversation("c1", "x");
            let others = [s.conversation("c2", "y"), s.conversation("c3", "z")];
            let t = s.t();
            let reach = vec![c("c2"), c("c3")];
            s.core.set_reachable(t, &c("c1"), reach).unwrap();
            if let Some(own) = own {
                works_for(&mut s, &one, own);
            }
            s.say("c1", "begin");
            let (turn, _, first) = start(&mut s, &one);
            for (to, about) in ["c2", "c3"].into_iter().zip(back) {
                let op = consult(to, ConsultScope::Conversation, Some(about));
                let reply = call(&mut s, &one, Some(&turn), op);
                assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
            }
            for (sid, _) in others.iter().zip(back) {
                s.serve(sid, "it goes");
            }
            s.complete(&one, &turn, "asked");
            let mut given = vec![first];
            if !back.is_empty() {
                let (turn, inputs, context) = start(&mut s, &one);
                assert_eq!(inputs.len(), back.len(), "{case}");
                let context = told(context);
                let words = format!("Project {}: {}", context.id, context.status);
                for id in back {
                    assert!(
                        words.contains(&format!("Project {id}: ")),
                        "{case}: {words}"
                    );
                }
                s.complete(&one, &turn, "read");
                given.push(Some(context));
            }
            assert_eq!(last_turn(&s, "c1").map(|p| p.id).as_deref(), own, "{case}");
            for context in given {
                let brief = context.as_ref().and_then(|p| p.brief.as_ref());
                let expected = own.map(|own| format!("brief of {own} number 0"));
                assert_eq!(brief, expected.as_ref(), "{case}: {context:?}");
                if own.is_none() {
                    assert!(context.is_none_or(|p| p.guide.is_none()), "{case}");
                }
            }
        }
    }
}

/// One question after another: the work still began at the first revision.
#[test]
fn work_that_asks_twice_is_told_from_where_it_began() {
    let (mut s, source) = sim();
    let (one, two) = two(&mut s);
    works_for(&mut s, &one, "beta");
    ask(&mut s, &one, ConsultScope::Conversation, None);
    source.change("beta", &["NORTE.md"]);
    s.serve(&two, "first");
    let (turn, _, _) = start(&mut s, &one);
    let again = consult("c2", ConsultScope::Conversation, None);
    call(&mut s, &one, Some(&turn), again);
    s.complete(&one, &turn, "one more");
    s.serve(&two, "second");
    s.serve(&one, "beta is fine");
    let last = warnings(&s).pop().expect("a warning");
    assert!(last.contains("left at revision beta-0"), "{last}");
}

/// An answer may enter the turn that runs: that turn stays of its project.
/// One that was asked at another revision waits for a turn of its own, which
/// tells what changed.
#[test]
fn an_answer_that_enters_a_running_turn_changes_nothing_of_it() {
    for changed in [false, true] {
        let (mut s, source) = sim();
        let (one, two) = two(&mut s);
        works_for(&mut s, &one, "beta");
        works_for(&mut s, &two, "alpha");
        ask(&mut s, &one, ConsultScope::Conversation, None);
        if changed {
            source.change("beta", &["NORTE.md"]);
        }
        s.say("c1", "meanwhile");
        let (turn, _, _) = start(&mut s, &one);
        s.serve(&two, "alpha says yes");
        let steer = s.take_request(&one, |r| matches!(r, Request::Steer { .. }));
        assert_eq!(steer.is_none(), changed, "{steer:?}");
        s.complete(&one, &turn, "done");
        assert_eq!(last_turn(&s, "c1").expect("a project").id, "beta");
        if changed {
            assert_eq!(warnings(&s), Vec::<String>::new());
            s.serve(&one, "beta is fine");
            let said = warnings(&s);
            assert_eq!(said.len(), 1, "{said:?}");
            assert!(said[0].contains("left at revision beta-0"), "{said:?}");
        }
    }
}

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
                sha256: Some(format!("sha256:{text}")),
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

/// `c2` works on a commission about alpha, with a goal and a role.
fn directed() -> (Sim, Arc<Fake>, Arc<Files>, SessionId, TurnId) {
    let (source, files) = (Arc::new(Fake::default()), Arc::new(Files::default()));
    let config = CoreConfig {
        direction: Some(files.clone()),
        ..with(&source)
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let (one, two) = two(&mut s);
    files.role("the role at the start");
    ask(&mut s, &one, ConsultScope::Conversation, Some("alpha"));
    let (turn, _, _) = start(&mut s, &two);
    aims(&mut s, "The old goal");
    (s, source, files, two, turn)
}

fn aims(s: &mut Sim, objective: &str) {
    let t = s.t();
    s.core
        .set_goal(t, &c("c2"), objective.into(), human())
        .unwrap();
    s.drain();
}

fn compacts(s: &mut Sim, sid: &SessionId, turn: &TurnId, request: &str) {
    let turn = Some(turn.clone());
    s.event(sid, AdapterEvent::Compacted { turn });
    let request = RequestId::new(request);
    s.event(
        sid,
        AdapterEvent::RestoreRequest {
            request,
            subagent_of: None,
        },
    );
}

/// What the harness that waits is given, if it was answered.
fn back(s: &mut Sim, sid: &SessionId) -> Option<(String, Option<ProjectContext>)> {
    match s.take_request(sid, |r| matches!(r, Request::Restore { .. }))? {
        Request::Restore {
            continuity,
            project,
            ..
        } => Some((continuity.unwrap_or_default(), project.map(|p| *p))),
        other => panic!("{other:?}"),
    }
}

fn restorations(s: &Sim, conv: &str) -> (Option<Timestamp>, Vec<Restoration>) {
    let all = s.obs().conversations;
    let one = all.into_iter().find(|x| x.id == c(conv)).unwrap();
    (one.compacted, one.restorations)
}

/// Goal, role and guide changed since the turn began: a compaction gives them
/// back as they are now, before the model goes on, and every one does.
#[test]
fn each_compaction_gives_the_direction_of_now_back_at_once() {
    let (mut s, source, files, sid, turn) = directed();
    files.role("the role of now");
    aims(&mut s, "The new goal");
    source.change("alpha", &["NORTE.md"]);
    compacts(&mut s, &sid, &turn, "r1");
    let (block, project) = back(&mut s, &sid).expect("answered");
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
    let project = told(project);
    assert_eq!(project.revision.as_deref(), Some("alpha-1"));
    assert_eq!(project.guide.as_deref(), Some("guide of alpha number 1"));
    assert_eq!(project.brief.as_deref(), Some("brief of alpha number 1"));
    assert!(project.status.contains("given it at alpha-0"));
    assert!(project.status.contains("NORTE.md"), "{}", project.status);
    // Not a receipt until the harness took it.
    assert!(restorations(&s, "c2").0.is_some());
    let request = RequestId::new("r1");
    s.event(&sid, AdapterEvent::Restored { request, bytes: 77 });
    let (pending, given) = restorations(&s, "c2");
    assert_eq!((pending, given.len()), (None, 1));
    assert_eq!((given[0].route, given[0].bytes), (RestoreRoute::AtOnce, 77));
    assert_eq!(given[0].goal, Some(s.obs().goals[0].revision));
    let revision = given[0].project.as_ref().and_then(|p| p.revision.clone());
    assert_eq!(revision.as_deref(), Some("alpha-1"));
    assert_eq!((given[0].files.len(), given[0].gaps.len()), (2, 1));
    // The second one in the same turn.
    files.role("the role of later");
    compacts(&mut s, &sid, &turn, "r2");
    let (block, _) = back(&mut s, &sid).expect("answered");
    assert!(block.contains("the role of later"), "{block}");
    let request = RequestId::new("r2");
    s.event(&sid, AdapterEvent::Restored { request, bytes: 5 });
    assert_eq!(restorations(&s, "c2").1.len(), 2);
    // The next prompt repeats none of it.
    s.complete(&sid, &turn, "done");
    ask_again(&mut s);
    let next = s.take_request(&sid, |r| matches!(r, Request::Prepare { .. }));
    let Some(Request::Prepare { continuity, .. }) = next else {
        panic!("{next:?}")
    };
    assert_eq!(continuity, None);
}

fn ask_again(s: &mut Sim) {
    s.say("c2", "and now?");
}

/// Whatever becomes of the wait, it ends: a source that is silent, a harness
/// that did not take the answer, a worker that ended. What was not taken goes
/// with the next prompt.
#[test]
fn a_compaction_nobody_answered_is_repaired_by_the_next_prompt() {
    for way in ["silent", "not taken", "ended"] {
        let (mut s, _, _, sid, turn) = directed();
        s.hold_looks = way != "not taken";
        compacts(&mut s, &sid, &turn, "r1");
        match way {
            "silent" => {
                assert!(back(&mut s, &sid).is_none(), "{way}");
                s.advance(LOOK_MAX_MS + 1);
                let (block, project) = back(&mut s, &sid).expect(way);
                assert!(block.contains("The old goal"), "{block}");
                assert!(told(project).status.contains("UNVERIFIED"));
            }
            "not taken" => assert!(back(&mut s, &sid).is_some()),
            _ => {
                s.exit(&sid);
                s.look();
                assert!(back(&mut s, &sid).is_none(), "{way}");
            }
        }
        s.hold_looks = false;
        let (pending, given) = restorations(&s, "c2");
        assert!(pending.is_some() && given.is_empty(), "{way}");
        if way == "ended" {
            continue;
        }
        s.complete(&sid, &turn, "done");
        ask_again(&mut s);
        let (turn, _) = {
            let next = s.sent.iter().find_map(|(_, r)| match r {
                Request::Prepare { continuity, .. } => continuity.clone(),
                _ => None,
            });
            assert!(next.is_some_and(|b| b.contains("the role at the start")));
            s.start(&sid)
        };
        s.complete(&sid, &turn, "answered");
        let (pending, given) = restorations(&s, "c2");
        assert_eq!((pending, given.len()), (None, 1), "{way}");
        assert_eq!(given[0].route, RestoreRoute::NextPrompt);
    }
}

/// The prompt already carried it when the harness asks (one that compacted as
/// its last turn ended): it is let go with nothing, and not told twice.
#[test]
fn a_prompt_that_carried_it_leaves_nothing_to_give() {
    let (mut s, _, _, sid, turn) = directed();
    let of = Some(turn.clone());
    s.event(&sid, AdapterEvent::Compacted { turn: of });
    s.complete(&sid, &turn, "done");
    ask_again(&mut s);
    s.start(&sid);
    let request = RequestId::new("r1");
    s.event(
        &sid,
        AdapterEvent::RestoreRequest {
            request,
            subagent_of: None,
        },
    );
    let (block, project) = back(&mut s, &sid).expect("answered");
    assert!(block.is_empty() && project.is_none());
}

/// A renewal is no compaction: the new session gets the files with its seed.
#[test]
fn a_renewed_session_gets_the_files_that_direct_it() {
    let (mut s, _, files, sid, turn) = directed();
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

/// A turn that compacts keeps what it was told of where its work left, and a
/// receipt names the project the turn works for, never one that came back.
#[test]
fn a_compaction_keeps_the_project_of_the_work_that_asked() {
    for (asker, at_once) in [(Some("beta"), true), (None, false)] {
        let (mut s, source) = sim();
        let (one, two) = two(&mut s);
        if let Some(project) = asker {
            works_for(&mut s, &one, project);
        }
        works_for(&mut s, &two, "alpha");
        s.say("c1", "is it fine?");
        let (turn, _, _) = start(&mut s, &one);
        let op = consult("c2", ConsultScope::Conversation, Some("alpha"));
        call(&mut s, &one, Some(&turn), op);
        source.change("beta", &["NORTE.md"]);
        if !at_once {
            s.event(&one, AdapterEvent::Compacted { turn: None });
        }
        s.complete(&one, &turn, "asked");
        s.serve(&two, "alpha says yes");
        let (turn, _, _) = start(&mut s, &one);
        if at_once {
            compacts(&mut s, &one, &turn, "r1");
            let project = told(back(&mut s, &one).expect("answered").1);
            assert_eq!(project.id, "beta");
            let left = "left at revision beta-0";
            assert!(project.status.contains(left), "{}", project.status);
            let request = RequestId::new("r1");
            s.event(&one, AdapterEvent::Restored { request, bytes: 1 });
        }
        s.complete(&one, &turn, "fine");
        let (pending, given) = restorations(&s, "c1");
        assert_eq!((pending, given.len()), (None, 1), "{asker:?}");
        let named = given[0].project.as_ref().map(|p| p.id.as_str());
        assert_eq!(named, asker);
    }
}

/// Goes on to the next prompt, and gives what it brings of the direction and
/// of the project.
fn next_prompt(s: &mut Sim, sid: &SessionId) -> (Option<String>, Option<ProjectContext>) {
    ask_again(s);
    let next = s.sent.iter().find_map(|(of, r)| match r {
        Request::Prepare {
            continuity,
            project,
            ..
        } if of == sid => Some((continuity.clone(), project.clone().map(|p| *p))),
        _ => None,
    });
    let (turn, _) = s.start(sid);
    s.complete(sid, &turn, "answered");
    next.expect("a prompt")
}

/// The goal and what follows it are whole however much the human wrote; one
/// too long to go whole is said to be cut, to the harness and in the receipt.
#[test]
fn the_goal_goes_whole_and_takes_nothing_from_the_rest() {
    let (mut s, _, _, sid, turn) = directed();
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
    let (block, _) = back(&mut s, &sid).expect("answered");
    for says in [
        only,
        "This turn works on",
        "the role at the start",
        "PLAN.md",
    ] {
        assert!(block.contains(says), "{says}: {block}");
    }
    let request = RequestId::new("r1");
    s.event(&sid, AdapterEvent::Restored { request, bytes: 1 });
    let cut = |s: &Sim| {
        let (_, given) = restorations(s, "c2");
        let gaps = &given.last().expect("a receipt").gaps;
        gaps.iter().any(|g| g.contains("the goal is cut"))
    };
    assert!(!cut(&s));
    aims(&mut s, &"long ".repeat(4_000));
    compacts(&mut s, &sid, &turn, "r2");
    let (block, _) = back(&mut s, &sid).expect("answered");
    assert!(block.contains("CUT HERE") && block.contains("PLAN.md"));
    let request = RequestId::new("r2");
    s.event(&sid, AdapterEvent::Restored { request, bytes: 1 });
    assert!(cut(&s));
}

/// The guide goes whole, once: the next prompt does not repeat it.
#[test]
fn the_guide_given_back_whole_is_not_given_twice() {
    for taken in [true, false] {
        let (mut s, _, _, sid, turn) = directed();
        works_for(&mut s, &sid, "alpha");
        compacts(&mut s, &sid, &turn, "r1");
        assert!(
            told(back(&mut s, &sid).expect("answered").1)
                .guide
                .is_some()
        );
        if taken {
            let request = RequestId::new("r1");
            s.event(&sid, AdapterEvent::Restored { request, bytes: 1 });
        }
        s.complete(&sid, &turn, "done");
        let (block, project) = next_prompt(&mut s, &sid);
        assert_eq!(told(project).guide.is_none(), taken);
        assert_eq!(block.is_none(), taken);
    }
}

/// A harness that is started again with its session is given the owner's files
/// as they are now with its next prompt, once, under its own cause.
#[test]
fn a_restarted_session_gets_the_files_as_they_are_now() {
    let (mut s, _, files, sid, turn) = directed();
    let t = s.t();
    s.core.pause_goal(t, &c("c2"), &human()).unwrap();
    s.drain();
    s.complete(&sid, &turn, "done");
    assert_eq!(next_prompt(&mut s, &sid).0, None, "it only began");
    s.exit(&sid);
    files.role("the role of now");
    s.boot(&sid);
    let block = next_prompt(&mut s, &sid).0.expect("the files");
    assert!(block.contains("the role of now") && block.contains("started again"));
    assert!(!block.contains("compacted this"), "{block}");
    let (pending, given) = restorations(&s, "c2");
    assert_eq!((pending, given.len()), (None, 1));
    assert_eq!(given[0].cause, RestoreCause::Restarted);
    assert_eq!((given[0].files.len(), given[0].gaps.len()), (2, 1));
    assert_eq!(next_prompt(&mut s, &sid).0, None, "given once");
}

/// A subagent that compacts gets the project it was started for, as it is
/// now, whatever its parent works for; it is no receipt of the session's.
#[test]
fn a_subagent_gets_its_own_project_as_it_is_now() {
    let (mut s, source, _, sid, turn) = directed();
    source.change("beta", &["NORTE.md"]);
    let request = RequestId::new("sub");
    let of = Some("beta".to_owned());
    s.event(
        &sid,
        AdapterEvent::RestoreRequest {
            request,
            subagent_of: of,
        },
    );
    let (block, project) = back(&mut s, &sid).expect("answered");
    let project = told(project);
    assert!(block.is_empty() && project.guide.is_none());
    assert_eq!(project.revision.as_deref(), Some("beta-1"));
    assert_eq!(project.brief.as_deref(), Some("brief of beta number 1"));
    let request = RequestId::new("sub");
    s.event(&sid, AdapterEvent::Restored { request, bytes: 1 });
    assert_eq!(restorations(&s, "c2"), (None, Vec::new()));
    s.complete(&sid, &turn, "done");
}

/// What could not be read of the project is a gap of the receipt, and a
/// compaction that got nothing back stays known after the next one did.
#[test]
fn health_keeps_the_gaps_and_the_compaction_nobody_answered() {
    let (mut s, source, _, sid, turn) = directed();
    compacts(&mut s, &sid, &turn, "r1");
    back(&mut s, &sid).expect("answered, and never taken");
    let first = restorations(&s, "c2").0.expect("pending");
    source.away(true);
    compacts(&mut s, &sid, &turn, "r2");
    back(&mut s, &sid).expect("answered");
    let request = RequestId::new("r2");
    s.event(&sid, AdapterEvent::Restored { request, bytes: 1 });
    let all = s.core.compactions();
    let view = all.iter().find(|v| v.conversation == c("c2")).unwrap();
    assert_eq!((view.pending_since, &view.not_given), (None, &vec![first]));
    let last = view.last.as_ref().expect("the second");
    assert_eq!(last.route, RestoreRoute::AtOnce);
    let away = |g: &String| g.contains("its origin is away");
    assert!(last.gaps.iter().any(away), "{:?}", last.gaps);
}
