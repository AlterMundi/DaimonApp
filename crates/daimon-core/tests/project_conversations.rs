//! Each project a conversation is asked about has one of its own (#1784):
//! where a request goes, what binds them together, what each project's
//! dossier keeps, and the ways back to one conversation.

mod common;

use std::path::Path;
use std::sync::Arc;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, CompactionSupport, ControllerOp, ControllerReply, PlaceKind, ProjectContext,
    Request, TurnInput,
};
use daimon_core::dossier::Dossiers;
use daimon_core::engine::ProjectView;
use daimon_core::ids::{HarnessName, HumanId, OriginalId, RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    Audience, Author, DeliveryKind, InputKind, InterruptCause, Phase, RefusalReason, ReportState,
    Surface, TurnResult,
};
use daimon_core::project::{Guide, KnownProject, Look, Projects};
use daimon_core::{CoreConfig, Store};

#[derive(Debug)]
struct List;

impl Projects for List {
    fn known(&self) -> Result<Vec<KnownProject>, String> {
        let one = |id: &str| KnownProject {
            id: id.into(),
            aliases: vec![format!("{id} net")],
        };
        Ok(["alpha", "beta", "gamma"].map(one).into())
    }

    fn look(&self, project: &str, since: &[String]) -> Look {
        let revision = format!("{project}-0");
        Look {
            guide: Some(Guide {
                text: format!("whole guide of {project}"),
                brief: format!("brief of {project}"),
                gaps: Vec::new(),
                changed: since.iter().map(|r| (r.clone(), Vec::new())).collect(),
                revision,
            }),
            unverified: None,
        }
    }
}

#[derive(Debug)]
struct Shelf;

impl Dossiers for Shelf {
    fn others(&self, project: &str) -> Result<Vec<(String, String)>, String> {
        Ok(vec![("Other".into(), format!("Other on {project}"))])
    }
}

fn with(parallel: usize) -> CoreConfig {
    CoreConfig {
        projects: Some(Arc::new(List)),
        project_conversations: Some(parallel),
        dossiers: Some(Arc::new(Shelf)),
        turn_deadline_ms: 600_000,
        ..config()
    }
}

/// The asked conversation `s`, up and open.
fn arbiter(parallel: usize) -> (Sim, SessionId) {
    let mut s = Sim::with(with(parallel), Store::memory().unwrap(), caps());
    let sid = s.conversation("s", "x");
    (s, sid)
}

/// Another entry's request `r{n}` about a project.
fn ask(s: &mut Sim, n: u32, project: Option<&str>, text: &str) -> OriginalId {
    let t = s.t();
    let received = s
        .core
        .receive_about(t, request(n, text), project.map(Into::into))
        .unwrap();
    s.drain();
    received.original
}

fn request(n: u32, text: &str) -> daimon_core::engine::Incoming {
    daimon_core::engine::Incoming {
        conversation: c("s"),
        author: Author::Session {
            id: "100:7".into(),
            name: Some("Asker".into()),
            request: format!("r{n}"),
            parent: None,
            depth: 0,
            arbiter: true,
        },
        surface: Surface::Internal,
        kind: InputKind::Text,
        text: text.into(),
        attachments: Vec::new(),
        return_address: daimon_core::model::ReturnAddress {
            surface: Surface::Internal,
            conversation: "100:7".into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: Some(format!("instruction:{n}")),
        envelope: None,
        wake: daimon_core::model::WakeClass::Evidence,
    }
}

fn view(s: &Sim, project: &str) -> ProjectView {
    let mut all = s.obs().projects;
    all.retain(|p| p.project == project);
    assert_eq!(all.len(), 1, "one conversation for {project}");
    all.remove(0)
}

/// The project's session, its worker up.
fn up(s: &mut Sim, project: &str) -> SessionId {
    let sid = view(s, project).session.expect("a session");
    s.boot(&sid);
    sid
}

fn begin(s: &mut Sim, sid: &SessionId) -> (TurnId, Vec<TurnInput>, Option<ProjectContext>) {
    let project = s.sent.iter().find_map(|(of, r)| match r {
        Request::Prepare { project, .. } if of == sid => Some(project.clone()),
        _ => None,
    });
    let (turn, inputs) = s.start(sid);
    (turn, inputs, project.flatten().map(|p| *p))
}

fn waits(s: &Sim, sid: &SessionId) -> bool {
    let to = |r: &Request| matches!(r, Request::Prepare { .. });
    !s.sent.iter().any(|(of, r)| of == sid && to(r))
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

/// The words of a call that was done, or of one that was not.
fn words(reply: ControllerReply) -> Result<String, String> {
    match reply {
        ControllerReply::Ok { note, .. } => Ok(note.unwrap_or_default()),
        ControllerReply::NotDone { why } => Err(why),
        other => panic!("{other:?}"),
    }
}

fn tell(project: &str) -> ControllerOp {
    ControllerOp::ProjectTell {
        project: project.into(),
        note: String::new(),
    }
}

fn place(project: Option<&str>, place: PlaceKind) -> ControllerOp {
    ControllerOp::ProjectPlace {
        project: project.map(Into::into),
        place,
    }
}

fn index(s: &mut Sim, sid: &SessionId, project: Option<&str>) -> String {
    let project = project.map(Into::into);
    words(call(s, sid, None, ControllerOp::ProjectIndex { project })).unwrap()
}

fn dossier(project: Option<&str>) -> ControllerOp {
    ControllerOp::Dossier {
        project: project.map(Into::into),
        of: None,
        notes: None,
        revision: None,
    }
}

fn posts(s: &Sim, kind: DeliveryKind) -> Vec<String> {
    let mut all = s.obs().deliveries;
    all.retain(|d| d.kind == kind && d.destination.surface == Surface::Telegram);
    all.into_iter().map(|d| d.text).collect()
}

/// Two projects are asked about at once: two sessions, each with its own
/// guide and none of the other's words; a second round lands where the first
/// was; the asked conversation goes on meanwhile and knows it all by index.
#[test]
fn two_projects_at_once_never_mix_and_a_second_round_finds_the_first() {
    let (mut s, main) = arbiter(3);
    let first = ask(&mut s, 1, Some("alpha"), "judge the red tree");
    ask(&mut s, 2, Some("beta"), "judge the blue tree");
    let (alpha, beta) = (up(&mut s, "alpha"), up(&mut s, "beta"));
    assert!(alpha != beta && alpha != main);
    let (a, inputs, guide) = begin(&mut s, &alpha);
    assert!(inputs[0].text.contains("red tree"));
    assert_eq!(
        guide.unwrap().guide.as_deref(),
        Some("whole guide of alpha")
    );
    let (b, inputs, guide) = begin(&mut s, &beta);
    assert!(!inputs[0].text.contains("red tree"));
    assert_eq!(guide.unwrap().guide.as_deref(), Some("whole guide of beta"));
    // Whoever is asked is free meanwhile.
    s.say("s", "how is it going?");
    let (turn, _, _) = begin(&mut s, &main);
    let seen = index(&mut s, &main, None);
    for project in [
        "- alpha: 0 ruling(s); at work now",
        "- beta: 0 ruling(s); at work now",
    ] {
        assert!(seen.contains(project), "{seen}");
    }
    s.complete(&main, &turn, "both at work");
    s.complete(&alpha, &a, "# ALIGNED\nthe red one");
    s.complete(&beta, &b, "Not yet: the blue one");
    assert_eq!(s.outcome_of(&first), "settled");
    // The same request again is the same one, asked by its own address.
    let t = s.t();
    let again = s.core.receive(t, request(1, "judge the red tree")).unwrap();
    assert!(again.duplicate && again.original == first);
    // Round two.
    ask(&mut s, 3, Some("alpha"), "and now?");
    let (turn, _, _) = begin(&mut s, &alpha);
    let own = words(call(&mut s, &alpha, Some(&turn), dossier(None))).unwrap();
    assert!(own.contains("ALIGNED") && !own.contains("blue"), "{own}");
    assert!(own.contains("Also kept by: Other"), "{own}");
    s.complete(&alpha, &turn, "still ALIGNED");
    let seen = index(&mut s, &main, Some("alpha"));
    for said in [
        "2 ruling(s)",
        "r1: «judge the red tree» → ALIGNED (guide alpha-0)",
        "still ALIGNED",
    ] {
        assert!(seen.contains(said), "{said}: {seen}");
    }
    assert!(!seen.contains("blue"));
    // Nobody sees them as conversations, and nothing of them is posted.
    assert_eq!(s.obs().conversations.len(), 1);
    assert_eq!(posts(&s, DeliveryKind::Answer), ["both at work"]);
    // With no project named, it is the asked conversation's, and says so.
    ask(&mut s, 4, None, "in general?");
    s.serve(&main, "in general, yes");
    let said = s.obs().turns.pop().unwrap().provenance;
    let said = serde_json::to_string(&said).unwrap();
    assert!(said.contains("No project was named"), "{said}");
}

/// The setting is off: everything is worked where it is asked, as before.
#[test]
fn without_the_setting_the_asked_conversation_works_them_all() {
    let config = CoreConfig {
        project_conversations: None,
        ..with(1)
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let main = s.conversation("s", "x");
    ask(&mut s, 1, Some("alpha"), "judge");
    let (turn, _, guide) = begin(&mut s, &main);
    assert!(guide.unwrap().guide.is_some());
    for op in [
        tell("alpha"),
        dossier(Some("alpha")),
        ControllerOp::ProjectIndex { project: None },
    ] {
        // An arbiter's turn passes nothing on, and there is nothing to read.
        let reply = call(&mut s, &main, Some(&turn), op);
        assert!(!matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    }
    s.complete(&main, &turn, "fine");
    assert!(s.obs().projects.is_empty());
}

/// So many turns at once, the asked conversation's among them; it is never
/// kept waiting itself, and the oldest request goes first.
#[test]
fn the_projects_share_one_bound_and_the_oldest_goes_first() {
    let (mut s, main) = arbiter(2);
    s.say("s", "work");
    let (turn, _, _) = begin(&mut s, &main);
    ask(&mut s, 1, Some("gamma"), "one");
    ask(&mut s, 2, Some("alpha"), "two");
    ask(&mut s, 3, Some("beta"), "three");
    let gamma = up(&mut s, "gamma");
    let (g, _, _) = begin(&mut s, &gamma);
    let (alpha, beta) = (up(&mut s, "alpha"), up(&mut s, "beta"));
    assert!(waits(&s, &alpha) && waits(&s, &beta));
    let why = view(&s, "alpha").waits_for.unwrap();
    assert!(why.contains("2 turns of this being"), "{why}");
    // One place is free: the oldest that waits takes it.
    s.complete(&main, &turn, "done");
    assert!(!waits(&s, &alpha) && waits(&s, &beta));
    // The asked conversation never waits for its projects.
    s.say("s", "and this?");
    assert!(!waits(&s, &main));
    s.complete(&gamma, &g, "ok");
    assert!(waits(&s, &beta), "two run: the main one and alpha");
    s.serve(&main, "yes");
    assert!(!waits(&s, &beta));
}

/// The loop brake counts them together with the asked one: three projects
/// have one allowance, not three.
#[test]
fn the_projects_spend_one_allowance_of_the_loop_brake() {
    let config = CoreConfig {
        automatic_limit: 6,
        consult_chain_limit: 100,
        consultation_deadline_ms: 100_000_000,
        ..with(3)
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    s.conversation("s", "x");
    let other = s.conversation("o", "y");
    let t = s.t();
    s.core.set_reachable(t, &c("s"), vec![c("o")]).unwrap();
    let mut sids = Vec::new();
    for (n, project) in [(1, "alpha"), (2, "beta"), (3, "gamma")] {
        let mut incoming = request(n, "work it out with the other");
        if let Author::Session { arbiter, .. } = &mut incoming.author {
            *arbiter = false;
        }
        let t = s.t();
        s.core
            .receive_about(t, incoming, Some(project.into()))
            .unwrap();
        s.drain();
        sids.push(up(&mut s, project));
    }
    // Each consults again on every answer: rounds that feed themselves.
    let consult = |s: &mut Sim, sid: &SessionId| {
        let Some((turn, _)) = s.take_prepare(sid) else {
            return false;
        };
        s.event(sid, AdapterEvent::Prepared { turn: turn.clone() });
        s.take_request(sid, |r| matches!(r, Request::Commit { .. }));
        let op = ControllerOp::Consult {
            to: c("o"),
            question: "again?".into(),
            scope: daimon_core::model::ConsultScope::Conversation,
            visibility: daimon_core::model::Visibility::Shared,
            project: None,
        };
        call(s, sid, Some(&turn), op);
        s.complete(sid, &turn, "asked");
        true
    };
    let mut rounds = 0;
    loop {
        let went = sids.iter().filter(|sid| consult(&mut s, sid)).count();
        if went == 0 {
            break;
        }
        rounds += went;
        assert!(rounds < 40, "nothing stops them");
        let mut n = 0;
        while let Some((turn, _)) = s.take_prepare(&other) {
            s.event(&other, AdapterEvent::Prepared { turn: turn.clone() });
            s.take_request(&other, |r| matches!(r, Request::Commit { .. }));
            n += 1;
            s.complete(&other, &turn, &format!("no {rounds} {n}"));
        }
    }
    // Three first questions and six rounds in all, whoever took them.
    assert_eq!(rounds, 3 + 6);
    let paused = s.obs().conversations;
    let paused = paused.iter().find(|v| v.id == c("s")).unwrap();
    assert!(paused.loop_paused.is_some());
}

/// The account is out for one of them: the others do not spend a try each.
/// Once any of them is served again, they go on.
#[test]
fn an_account_that_is_out_for_one_is_out_for_all() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _) = s.take_prepare(&alpha).unwrap();
    s.event(&alpha, AdapterEvent::Prepared { turn: turn.clone() });
    let reset = Some(Timestamp(s.now + 3_600_000));
    let result = TurnResult::RefusedBeforeWork {
        reason: RefusalReason::Quota,
        reset,
    };
    s.outcome(&alpha, &turn, result);
    ask(&mut s, 2, Some("beta"), "two");
    let beta = up(&mut s, "beta");
    assert!(waits(&s, &beta));
    let why = view(&s, "beta").waits_for.unwrap();
    assert!(why.contains("quota"), "{why}");
    // The human writes, and the account serves again (another seat).
    s.say("s", "hello");
    s.serve(&main, "hi");
    assert!(!waits(&s, &beta));
    s.serve(&beta, "ok");
    s.advance(3_600_000);
    s.serve(&alpha, "ok too");
    assert!(view(&s, "alpha").open.is_empty());
}

/// A person's words go to the project as theirs, and the answer comes back
/// to them; the dossier keeps the words as written.
#[test]
fn a_persons_words_reach_the_project_as_theirs() {
    let (mut s, main) = arbiter(3);
    let asked = s.say("s", "alpha stays small, no plugins");
    let (turn, _, _) = begin(&mut s, &main);
    let op = ControllerOp::ProjectTell {
        project: "alpha net".into(),
        note: "he means the tree of today".into(),
    };
    let said = words(call(&mut s, &main, Some(&turn), op)).unwrap();
    assert!(said.contains("Passed to the conversation of project alpha"));
    let twice = words(call(&mut s, &main, Some(&turn), tell("alpha"))).unwrap_err();
    assert!(twice.contains("already"), "{twice}");
    s.complete(&main, &turn, "I passed it on");
    let alpha = up(&mut s, "alpha");
    let (turn, inputs, _) = begin(&mut s, &alpha);
    assert_eq!(inputs[0].author, "human:100");
    assert!(inputs[0].text.starts_with("alpha stays small, no plugins"));
    assert!(inputs[0].text.contains("not from whoever wrote it"));
    let done = ControllerOp::Report {
        commission: String::new(),
        state: ReportState::Done,
        text: String::new(),
    };
    call(&mut s, &alpha, Some(&turn), done);
    s.complete(&alpha, &turn, "Noted: small");
    let (turn, inputs, _) = begin(&mut s, &main);
    assert!(inputs[0].text.contains("Noted: small"));
    s.complete(&main, &turn, "alpha has it: small");
    assert_eq!(s.outcome_of(&asked), "settled");
    assert_eq!(posts(&s, DeliveryKind::Answer), ["alpha has it: small"]);
    let own = words(call(&mut s, &alpha, None, dossier(None))).unwrap();
    assert!(
        own.contains("human:100:\n> alpha stays small, no plugins"),
        "{own}"
    );
    assert!(own.contains("asked by human:100"), "{own}");
}

/// What a person wrote in private is not passed on, and is not lost either:
/// the asked conversation answers it, there, with the project's guide.
#[test]
fn a_private_message_is_answered_in_the_main_conversation_with_the_guide() {
    let (mut s, main) = arbiter(3);
    let id = HumanId::new("100");
    let asked = s.say_as(
        "s",
        "between us, is alpha any good?",
        Surface::Telegram,
        InputKind::Text,
        human(),
        Audience::Human { id: id.clone() },
    );
    let (turn, _, guide) = begin(&mut s, &main);
    assert!(guide.is_none());
    let said = words(call(&mut s, &main, Some(&turn), tell("alpha"))).unwrap();
    assert!(
        said.contains("in private") && said.contains("next turn"),
        "{said}"
    );
    s.complete(&main, &turn, "one moment");
    // No conversation of the project was opened, and none holds the words.
    assert!(s.obs().originals.iter().all(|o| o.conversation == c("s")));
    let (turn, inputs, guide) = begin(&mut s, &main);
    assert_eq!(
        guide.unwrap().guide.as_deref(),
        Some("whole guide of alpha")
    );
    assert!(inputs[0].text.contains("between us"), "{}", inputs[0].text);
    let again = words(call(&mut s, &main, Some(&turn), tell("alpha"))).unwrap_err();
    assert!(again.contains("answer it now"), "{again}");
    s.complete(&main, &turn, "between us, yes");
    assert_eq!(s.outcome_of(&asked), "settled");
    let mut answer = s.obs().deliveries.into_iter();
    let answer = answer.rfind(|d| d.kind == DeliveryKind::Answer);
    let answer = answer.unwrap();
    assert_eq!(answer.audience, Audience::Human { id });
    assert!(answer.text.contains("between us, yes"));
    let seen = index(&mut s, &main, Some("alpha"));
    assert!(
        seen.contains("private message, handled in the main conversation"),
        "{seen}"
    );
    assert!(!seen.contains("between us"), "{seen}");
    let kept = words(call(&mut s, &main, None, dossier(Some("alpha")))).unwrap();
    assert!(!kept.contains("between us"), "{kept}");
}

/// The way out a daimon takes alone: the project is worked in the main
/// conversation, which gets what waits at once, what runs when its turn ends
/// and what is still owed; and later it has its own again, with its history.
#[test]
fn a_project_is_given_back_and_has_its_own_again() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    let progress = ControllerOp::Report {
        commission: "r1".into(),
        state: ReportState::Progress,
        text: "half of it".into(),
    };
    call(&mut s, &alpha, Some(&turn), progress);
    let second = ask(&mut s, 2, Some("beta"), "two");
    let beta = view(&s, "beta").session.unwrap();
    let open = s.core.project_work(&c("s"));
    let names: Vec<&str> = open.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(names, ["alpha", "beta"]);
    assert!(open[1].1[0].contains("r2 of Asker (queued)"), "{open:?}");
    let said = words(call(&mut s, &main, None, place(None, PlaceKind::Here))).unwrap();
    assert!(said.contains("main conversation now"), "{said}");
    // What had not begun is the main one's now, with the guide.
    let (turn2, inputs, guide) = begin(&mut s, &main);
    assert!(inputs[0].text.contains("two") && guide.unwrap().guide.is_some());
    assert!(s.take_prepare(&beta).is_none());
    s.complete(&main, &turn2, "answered here");
    assert_eq!(s.outcome_of(&second), "settled");
    // What ran ends where it was; what it still owes is reminded here.
    s.complete(&alpha, &turn, "half");
    assert!(s.core.project_work(&c("s")).is_empty());
    let mut owed = s.core.commissions_owed(&c("s"));
    owed.sort();
    assert_eq!(owed, ["r1"]);
    s.advance(60_001);
    let (turn, inputs, _) = begin(&mut s, &main);
    assert!(inputs[0].text.contains("Reminder 1"), "{}", inputs[0].text);
    s.complete(&main, &turn, "the rest");
    // A new one stays here, until it is given its own again.
    ask(&mut s, 3, Some("alpha"), "three");
    s.serve(&main, "three here");
    let seen = index(&mut s, &main, None);
    assert!(
        seen.contains("- alpha: 3 ruling(s); worked in the main"),
        "{seen}"
    );
    call(&mut s, &main, None, place(None, PlaceKind::Own));
    ask(&mut s, 4, Some("alpha"), "four");
    let (turn, _, _) = begin(&mut s, &alpha);
    let own = words(call(&mut s, &alpha, Some(&turn), dossier(None))).unwrap();
    assert!(
        own.contains("half")
            && own.contains("three here")
            && own.contains("in the main conversation"),
        "{own}"
    );
}

/// A person's words that wait there come back to be answered here.
#[test]
fn a_persons_words_come_back_when_the_project_does() {
    let (mut s, main) = arbiter(1);
    let asked = s.say("s", "tell alpha");
    let (turn, _, _) = begin(&mut s, &main);
    call(&mut s, &main, Some(&turn), tell("alpha"));
    call(
        &mut s,
        &main,
        Some(&turn),
        place(Some("alpha"), PlaceKind::Here),
    );
    s.complete(&main, &turn, "passed on");
    let (turn, inputs, guide) = begin(&mut s, &main);
    assert!(inputs[0].text.contains("tell alpha") && guide.unwrap().guide.is_some());
    s.complete(&main, &turn, "here it is");
    assert_eq!(s.outcome_of(&asked), "settled");
    assert!(s.core.project_work(&c("s")).is_empty());
    assert!(s.obs().consultations.iter().all(|c| c.answer.is_none()));
}

/// A Stop is of all of them, said once, when nothing of any runs; Resume too.
#[test]
fn a_stop_stops_the_projects_with_it() {
    let (mut s, main) = arbiter(3);
    s.say("s", "hello");
    s.serve(&main, "hi");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    ask(&mut s, 2, Some("alpha"), "two");
    let t = s.t();
    s.core.stop(t, &c("s"), &human()).unwrap();
    s.drain();
    assert!(
        s.take_request(&alpha, |r| matches!(r, Request::Interrupt { .. }))
            .is_some()
    );
    let notices = posts(&s, DeliveryKind::Notice);
    assert!(
        notices.last().unwrap().starts_with("Stopping"),
        "{notices:?}"
    );
    let t = s.t();
    let early = s.core.resume_as(t, &c("s"), human()).unwrap_err();
    assert!(early.to_string().contains("project alpha"), "{early}");
    let cut = TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: Vec::new(),
    };
    s.outcome(&alpha, &turn, cut);
    let notices = posts(&s, DeliveryKind::Notice);
    let stopped = notices.iter().filter(|n| n.starts_with("Stopped")).count();
    assert_eq!(stopped, 1, "{notices:?}");
    assert!(view(&s, "alpha").stopped && waits(&s, &alpha));
    // Stopped, what waits can still be given back or stay.
    let t = s.t();
    s.core.resume_as(t, &c("s"), human()).unwrap();
    s.drain();
    s.serve(&alpha, "two");
}

/// What a project's harness runs by itself holds the Stop as the main
/// conversation's does: "Stopped" waits for it, names what goes on, and is
/// taken back when work is found later.
#[test]
fn a_stop_waits_for_what_a_projects_harness_runs_by_itself() {
    let halts = daimon_core::contract::Capabilities {
        halt: true,
        ..caps()
    };
    let mut s = Sim::with(with(3), Store::memory().unwrap(), halts);
    let main = s.conversation("s", "x");
    s.say("s", "hello");
    s.serve(&main, "hi");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "ruled");
    let halted = |s: &mut Sim, sid: &SessionId, runs: Option<&str>, background: &[&str]| {
        let event = AdapterEvent::Halted {
            order: s.halts.get(sid).copied().expect("it was asked to stop"),
            runs: runs.map(Into::into),
            background: background.iter().map(ToString::to_string).collect(),
        };
        s.event(sid, event);
    };
    let last = |s: &Sim| posts(s, DeliveryKind::Notice).pop().unwrap_or_default();
    let t = s.t();
    s.core.stop(t, &c("s"), &human()).unwrap();
    s.drain();
    halted(&mut s, &main, None, &[]);
    halted(&mut s, &alpha, Some("a subagent"), &["make"]);
    assert!(
        last(&s).contains("alpha") && last(&s).contains("a subagent"),
        "{}",
        last(&s)
    );
    let t = s.t();
    assert!(s.core.resume_as(t, &c("s"), human()).is_err());
    halted(&mut s, &alpha, None, &["make"]);
    let told = last(&s);
    assert!(
        told.starts_with("Stopped. No turn runs") && told.contains("project alpha: make"),
        "{told}"
    );
    // Work found after that: the Stop is not confirmed any more.
    halted(&mut s, &alpha, Some("a wake"), &[]);
    let t = s.t();
    assert!(s.core.resume_as(t, &c("s"), human()).is_err());
    halted(&mut s, &alpha, None, &[]);
    let told = last(&s);
    assert!(
        told.contains("After \"Stopped\"") && told.contains("project alpha: a wake"),
        "{told}"
    );
    // One that does not end is ended, and starts again with its next work.
    halted(&mut s, &alpha, Some("a wake"), &["make"]);
    s.advance(config().interrupt_grace_ms + 1);
    assert_eq!(s.ended, std::slice::from_ref(&alpha));
    s.exit(&alpha);
    assert!(last(&s).contains("make"), "{}", last(&s));
    let t = s.t();
    s.core.resume_as(t, &c("s"), human()).unwrap();
    s.drain();
    ask(&mut s, 2, Some("alpha"), "two");
    assert_eq!(up(&mut s, "alpha"), alpha);
    s.serve(&alpha, "ruled again");
}

/// A restart in the middle of a ruling: the turn is the project's still, the
/// dossier is there, and a worker is started only where there is work.
#[test]
fn a_restart_keeps_every_project() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(with(3), Store::open(&path).unwrap(), caps());
    s.conversation("s", "x");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "ALIGNED");
    ask(&mut s, 2, Some("beta"), "two");
    let beta = up(&mut s, "beta");
    let (turn, _, _) = begin(&mut s, &beta);
    let before = s.obs();
    let now = s.now;
    drop(s);
    let mut s = again(&path, now);
    let mut started: Vec<&str> = s.started.iter().map(|(sid, _)| sid.as_str()).collect();
    started.sort_unstable();
    assert_eq!(started, [beta.as_str(), "s~1"], "alpha has nothing to do");
    s.boot(&SessionId::new("s~1"));
    let done = daimon_core::contract::RecoveredTurn {
        turn,
        given: None,
        attempts: Vec::new(),
        outcome: Some(TurnResult::completed(vec![
            daimon_core::model::ResultPart {
                text: "NOT YET".into(),
                audience: None,
            },
        ])),
        stopped_early: None,
    };
    s.boot_with(&beta, vec![done]);
    assert!(
        s.resumed
            .contains(&(beta.clone(), Some(format!("native-{beta}"))))
    );
    let main = SessionId::new("s~1");
    let seen = index(&mut s, &main, None);
    assert!(
        seen.contains("→ ALIGNED") && seen.contains("→ NOT YET"),
        "{seen}"
    );
    ask(&mut s, 3, Some("alpha"), "three");
    assert!(s.started.iter().any(|(sid, _)| sid == &alpha));
    s.boot(&alpha);
    s.serve(&alpha, "still");
    assert_eq!(before.projects.len(), 2);
    assert!(s.core.indexes_consistent());
}

fn again(path: &Path, now: u64) -> Sim {
    Sim::reopen(path, with(3), caps(), now)
}

/// The harness compacts in the middle of a ruling: the guide and the dossier
/// come back whole, not a summary of them, and the record says it was read
/// again. The notes of the main conversation arrive with the next turn.
#[test]
fn a_compaction_gives_the_guide_and_the_dossier_back_whole() {
    let mut able = caps();
    able.compaction = Some(CompactionSupport { at_once: true });
    let mut s = Sim::with(with(3), Store::memory().unwrap(), able);
    let main = s.conversation("s", "x");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "ALIGNED on the first tree");
    ask(&mut s, 2, Some("alpha"), "two");
    let (turn, _, guide) = begin(&mut s, &alpha);
    assert!(guide.unwrap().guide.is_none(), "it has it");
    let of = Some(turn.clone());
    s.event(&alpha, AdapterEvent::Compacted { turn: of });
    let request = RequestId::new("back");
    s.event(
        &alpha,
        AdapterEvent::RestoreRequest {
            request: request.clone(),
        },
    );
    let given = s.take_request(&alpha, |r| matches!(r, Request::Restore { .. }));
    let Some(Request::Restore {
        continuity: Some(block),
        project: Some(project),
        ..
    }) = given
    else {
        panic!("{given:?}");
    };
    assert!(block.contains("ALIGNED on the first tree"), "{block}");
    assert_eq!(project.guide.as_deref(), Some("whole guide of alpha"));
    s.event(&alpha, AdapterEvent::Restored { request, bytes: 9 });
    s.complete(&alpha, &turn, "ALIGNED again");
    let seen = words(call(&mut s, &main, None, dossier(Some("alpha")))).unwrap();
    let said = "guide read at alpha-0, and again at alpha-0 after a compaction";
    assert!(seen.contains(said), "{seen}");
    // It is not given twice.
    ask(&mut s, 3, Some("alpha"), "three");
    let (turn, _, guide) = begin(&mut s, &alpha);
    assert!(guide.unwrap().guide.is_none());
    s.complete(&alpha, &turn, "fine");
    // The main one's own compaction is given the index.
    s.event(&main, AdapterEvent::Compacted { turn: None });
    let request = RequestId::new("main");
    s.event(&main, AdapterEvent::RestoreRequest { request });
    let given = s.take_request(&main, |r| matches!(r, Request::Restore { .. }));
    let Some(Request::Restore {
        continuity: Some(block),
        ..
    }) = given
    else {
        panic!("{given:?}");
    };
    assert!(block.contains("- alpha: 3 ruling(s)"), "{block}");
}

/// The notes are the ruler's: replaced whole and only over the revision they
/// were read at, bounded, and told where they were changed elsewhere.
#[test]
fn the_notes_are_written_over_what_was_read() {
    let (mut s, main) = arbiter(3);
    let write = |notes: &str, revision| ControllerOp::Dossier {
        project: Some("alpha".into()),
        of: None,
        notes: Some(notes.into()),
        revision,
    };
    // The first one is the main conversation's, before the project's opens.
    let said = words(call(
        &mut s,
        &main,
        None,
        write("the rule of the house", Some(0)),
    ))
    .unwrap();
    assert!(said.contains("revision 1"), "{said}");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (_, seed) = s.seeds.last().unwrap();
    let seed = seed.as_ref().unwrap();
    assert!(seed.contains("the rule of the house") && seed.contains("project alpha alone"));
    let (turn, inputs, _) = begin(&mut s, &alpha);
    assert!(!inputs[0].text.contains("written again"));
    let stale = words(call(&mut s, &alpha, Some(&turn), write("mine", Some(0)))).unwrap_err();
    assert!(stale.contains("at revision 1"), "{stale}");
    let long = "x".repeat(13_000);
    let long = words(call(&mut s, &alpha, Some(&turn), write(&long, Some(1)))).unwrap_err();
    assert!(long.contains("at most"), "{long}");
    words(call(&mut s, &alpha, Some(&turn), write("mine", Some(1)))).unwrap();
    s.complete(&alpha, &turn, "ok");
    words(call(&mut s, &main, None, write("ours", Some(2)))).unwrap();
    for expected in [true, false] {
        ask(&mut s, if expected { 2 } else { 3 }, Some("alpha"), "next");
        let (turn, inputs, _) = begin(&mut s, &alpha);
        let told = inputs[0].text.contains("revision 3:\n    ours");
        assert_eq!(told, expected, "{}", inputs[0].text);
        s.complete(&alpha, &turn, "ok");
    }
    let other = ControllerOp::Dossier {
        project: None,
        of: Some("other".into()),
        notes: None,
        revision: None,
    };
    let other = words(call(&mut s, &alpha, None, other)).unwrap();
    assert!(other.contains("Other on alpha"), "{other}");
}

/// The files of a dossier hold all of it, or it says so: a failed write loses
/// nothing, is told once and is tried again.
#[test]
fn a_failed_write_of_the_files_is_told_once_and_tried_again() {
    let (mut s, main) = arbiter(3);
    s.say("s", "hello");
    s.serve(&main, "hi");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "ALIGNED");
    let due = s.core.dossiers_due(Timestamp(s.now));
    assert_eq!(due.len(), 1);
    assert!(due[0].current.contains("ALIGNED"));
    assert_eq!(due[0].months.len(), 1);
    for _ in 0..2 {
        let t = s.t();
        let failed = Err("no space left".to_string());
        s.core
            .dossier_written(t, &due[0].id, due[0].seq, failed)
            .unwrap();
        assert!(s.core.dossiers_due(Timestamp(s.now)).is_empty());
        s.advance(60_000);
        assert_eq!(s.core.dossiers_due(Timestamp(s.now)).len(), 1);
    }
    let told = posts(&s, DeliveryKind::Notice);
    assert_eq!(
        told.iter().filter(|n| n.contains("no space left")).count(),
        1
    );
    assert!(view(&s, "alpha").unwritten);
    assert!(index(&mut s, &main, None).contains("no space left"));
    let t = s.t();
    s.core
        .dossier_written(t, &due[0].id, due[0].seq, Ok(()))
        .unwrap();
    assert!(!view(&s, "alpha").unwritten && view(&s, "alpha").file.error.is_none());
}

/// Another harness for the being is another for its projects, each when its
/// own turn ends; and a session that serves no more is renewed on request.
/// Each new one begins with the dossier.
#[test]
fn a_projects_session_changes_when_it_is_at_rest() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    let said = words(call(
        &mut s,
        &main,
        None,
        place(Some("alpha"), PlaceKind::Renew),
    ))
    .unwrap();
    assert!(said.contains("once nothing runs"), "{said}");
    ask(&mut s, 2, Some("alpha"), "two");
    assert_eq!(view(&s, "alpha").session.as_ref(), Some(&alpha));
    s.complete(&alpha, &turn, "ALIGNED");
    assert!(s.ended.contains(&alpha) && waits(&s, &alpha));
    s.exit(&alpha);
    let second = up(&mut s, "alpha");
    assert_ne!(second, alpha);
    let (_, seed) = s.seeds.last().unwrap();
    let seed = seed.clone().unwrap();
    assert!(seed.contains("ALIGNED") && seed.contains(&format!("native-{alpha}")));
    s.serve(&second, "two");
    // The asked conversation moves to another harness.
    let t = s.t();
    let harness = HarnessName::new("z");
    s.exit(&main);
    s.core
        .select_harness(t, &c("s"), harness.clone(), Some(human()), None)
        .unwrap();
    s.drain();
    s.exit(&second);
    let third = view(&s, "alpha").session.unwrap();
    assert_ne!(third, second);
    ask(&mut s, 3, Some("alpha"), "three");
    assert!(s.started.contains(&(third.clone(), harness)));
    s.boot(&third);
    s.serve(&third, "three");
    assert!(s.obs().originals.iter().all(|o| o.phase == Phase::Answered));
}
