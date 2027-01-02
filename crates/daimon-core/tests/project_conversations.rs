//! Each project a conversation is asked about has one of its own (#1784):
//! where a request goes, what binds them together, what each is given, and the
//! ways back.

mod common;

use std::path::Path;
use std::sync::Arc;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, CompactionSupport, ContractVersion, ControllerOp, ControllerReply, HoldCondition,
    Holder, IdentityCheck, ProbeResult, ProjectContext, Request, TurnInput,
};
use daimon_core::engine::{ArbiterQuota, Paused, ProjectView};
use daimon_core::ids::{
    HarnessName, HumanId, Order, OriginalId, RequestId, SessionId, Timestamp, TurnId,
};
use daimon_core::model::{
    Audience, Author, ConsultScope, DeliveryKind, InputKind, InterruptCause, Phase, RefusalReason,
    ReportState, Surface, TurnResult, Visibility,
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

fn with(parallel: usize) -> CoreConfig {
    CoreConfig {
        projects: Some(Arc::new(List)),
        project_conversations: parallel,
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
            words: None,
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

/// What is passed on to the conversation of a project.
fn pass(project: &str) -> ControllerOp {
    ControllerOp::HandOver {
        to: c(""),
        message: None,
        scope: ConsultScope::Conversation,
        visibility: Visibility::Shared,
        project: Some(project.into()),
    }
}

fn consult(to: &str, question: &str, project: Option<&str>) -> ControllerOp {
    ControllerOp::Consult {
        to: c(to),
        question: question.into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Shared,
        project: project.map(Into::into),
    }
}

/// What the `project` call says of them.
fn index(s: &mut Sim, sid: &SessionId) -> String {
    words(call(s, sid, None, ControllerOp::Project { renew: None })).unwrap()
}

fn report(state: ReportState, text: &str) -> ControllerOp {
    ControllerOp::Report {
        commission: String::new(),
        state,
        text: text.into(),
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
    let seen = index(&mut s, &main);
    for project in ["- alpha: working", "- beta: working"] {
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
    s.complete(&alpha, &turn, "still ALIGNED");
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

/// An arbiter's quota is one for all it is asked, whatever the project, and a
/// request over it opens nothing.
#[test]
fn the_projects_spend_one_quota_of_an_arbiter() {
    let quota = ArbiterQuota {
        daily: Some(2),
        weekly: None,
    };
    let config = CoreConfig {
        arbiter_quota: quota,
        ..with(3)
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    s.conversation("s", "x");
    let t = s.t();
    s.core.set_arbiter(t, &c("s"), true).unwrap();
    let within = [
        ask(&mut s, 1, Some("alpha"), "one"),
        ask(&mut s, 2, None, "two"),
    ];
    let over = [
        ask(&mut s, 3, Some("beta"), "three"),
        ask(&mut s, 4, None, "four"),
    ];
    // One asked again is the same one.
    assert_eq!(ask(&mut s, 3, Some("beta"), "three"), over[0]);
    let obs = s.obs();
    let of = |id| obs.originals.iter().find(|o| &o.id == id).unwrap();
    assert!(within.iter().all(|id| of(id).phase != Phase::Answered));
    for id in &over {
        let o = of(id);
        let report = &o.commission.as_ref().unwrap().reports[0];
        assert!(o.phase == Phase::Answered && o.attempts.is_empty(), "{o:?}");
        assert_eq!(report.state, ReportState::Declined);
        assert!(report.text.contains("2 of 2 today"), "{}", report.text);
    }
    assert_eq!(s.core.arbiter_usage(&c("s"))[0].1.day, 2);
    assert_eq!(view(&s, "beta").session, None, "nothing was started for it");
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
        let op = consult("o", "again?", None);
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

/// A person's words are passed on as they wrote them, by an arbiter too, and
/// the answer comes back to be told to them.
#[test]
fn a_persons_words_are_passed_on_and_the_answer_comes_back() {
    let (mut s, main) = arbiter(3);
    let asked = s.say("s", "alpha stays small, no plugins");
    let (turn, _, _) = begin(&mut s, &main);
    let said = words(call(&mut s, &main, Some(&turn), pass("alpha net"))).unwrap();
    assert!(
        said.contains("your conversation of project alpha"),
        "{said}"
    );
    let twice = words(call(&mut s, &main, Some(&turn), pass("alpha"))).unwrap();
    assert!(twice.contains("already"), "{twice}");
    s.complete(&main, &turn, "");
    let alpha = up(&mut s, "alpha");
    let (turn, inputs, guide) = begin(&mut s, &alpha);
    assert!(guide.unwrap().guide.is_some());
    assert!(inputs[0].text.contains("alpha stays small, no plugins"));
    // It asks nobody of its own being, and has no goal nor topics.
    for op in [
        pass("beta"),
        ControllerOp::GoalSet {
            objective: "x".into(),
        },
    ] {
        words(call(&mut s, &alpha, Some(&turn), op)).unwrap_err();
    }
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "Noted: small");
    let (turn, inputs, guide) = begin(&mut s, &main);
    assert!(guide.is_none(), "the main conversation has no project");
    let text = &inputs[0].text;
    assert!(
        text.contains("Noted: small") && text.contains("[Project alpha, guide at"),
        "{text}"
    );
    s.complete(&main, &turn, "alpha has it: small");
    assert_eq!(s.outcome_of(&asked), "settled");
    let answers = posts(&s, DeliveryKind::Answer);
    assert_eq!(answers, ["alpha has it: small"]);
}

/// What only its writer may see is not passed on: the asked conversation
/// answers it, with no guide, and the person is told so.
#[test]
fn a_private_message_is_answered_in_the_main_conversation_without_a_guide() {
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
    let (turn, inputs, guide) = begin(&mut s, &main);
    assert!(guide.is_none());
    assert!(inputs[0].text.contains("no project guide was applied"));
    for op in [pass("alpha"), consult("", "is it?", Some("alpha"))] {
        let why = words(call(&mut s, &main, Some(&turn), op)).unwrap_err();
        assert!(why.contains("not passed on"), "{why}");
    }
    s.complete(&main, &turn, "between us, yes");
    assert_eq!(s.outcome_of(&asked), "settled");
    assert!(s.obs().projects.is_empty() && s.obs().consultations.is_empty());
    let own = |s: &Sim, kind| {
        let mut all = s.obs().deliveries;
        all.retain(|d| d.kind == kind);
        all
    };
    let (answer, notice) = (own(&s, DeliveryKind::Answer), own(&s, DeliveryKind::Notice));
    assert_eq!(answer[0].text, "between us, yes");
    assert_eq!(notice.len(), 1, "{notice:?}");
    assert!(notice[0].text.contains("no project guide was applied"));
    assert!(notice[0].text.contains("no ruling of the project"));
    for d in [&answer[0], &notice[0]] {
        assert_eq!(d.audience, Audience::Human { id: id.clone() });
    }
}

/// A private request of another entry keeps that: neither a list nor a notice
/// quotes it.
#[test]
fn what_is_open_is_named_without_the_words_of_a_private_request() {
    let (mut s, main) = arbiter(3);
    s.say("s", "ask alpha");
    let (turn, _, _) = begin(&mut s, &main);
    for (visibility, question) in [
        (Visibility::Shared, "the open matter"),
        (Visibility::Private, "the closed matter"),
    ] {
        let op = ControllerOp::Consult {
            to: c(""),
            question: question.into(),
            scope: ConsultScope::Conversation,
            visibility,
            project: Some("alpha".into()),
        };
        words(call(&mut s, &main, Some(&turn), op)).unwrap();
    }
    let open = view(&s, "alpha").open.join("\n");
    assert!(
        open.contains("the open matter") && !open.contains("closed matter"),
        "{open}"
    );
    assert_eq!(open.matches("commission").count(), 2, "{open}");
}

/// One that had no answer is not named as answered.
#[test]
fn what_was_cut_is_not_named_as_answered() {
    let (mut s, main) = arbiter(3);
    s.say("s", "ask alpha");
    let (turn, _, _) = begin(&mut s, &main);
    let asks = consult("", "is it right?", Some("alpha"));
    words(call(&mut s, &main, Some(&turn), asks)).unwrap();
    s.complete(&main, &turn, "asked");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "half");
    let answered = "(answered, not reported as finished)";
    let open = view(&s, "alpha").open;
    assert!(open.len() == 1 && open[0].ends_with(answered), "{open:?}");
    let (turn, _, _) = begin(&mut s, &main);
    let asks = consult("", "and this?", Some("alpha"));
    words(call(&mut s, &main, Some(&turn), asks)).unwrap();
    s.complete(&main, &turn, "asked again");
    let (turn, _, _) = begin(&mut s, &alpha);
    let t = s.t();
    s.core.stop(t, &c("s"), &human()).unwrap();
    s.drain();
    cut(&mut s, &alpha, &turn);
    let t = s.t();
    s.core.resume_as(t, &c("s"), human()).unwrap();
    s.drain();
    let open = view(&s, "alpha").open;
    let ends = ["(cut before its end, and part of it may be done)", answered];
    let named = ends.map(|end| open.iter().filter(|o| o.ends_with(end)).count());
    assert_eq!(named, [1, 1], "{open:?}");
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
    assert!(early.to_string().contains("alpha"), "{early}");
    let cut = TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: Vec::new(),
    };
    s.outcome(&alpha, &turn, cut);
    let notices = posts(&s, DeliveryKind::Notice);
    let stopped = notices.iter().filter(|n| n.starts_with("Stopped")).count();
    assert_eq!(stopped, 1, "{notices:?}");
    assert!(view(&s, "alpha").stopped && waits(&s, &alpha));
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
/// session is the same, and a worker is started only where there is work.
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

/// The harness compacts in the middle of a ruling: the guide comes back whole,
/// not a summary of it, at once and only once; the main conversation's own
/// compaction is given none.
#[test]
fn a_compaction_gives_the_guide_back_whole() {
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
    let back = |s: &mut Sim, sid: &SessionId, turn: Option<TurnId>| {
        s.event(sid, AdapterEvent::Compacted { turn });
        let request = RequestId::new("back");
        s.event(
            sid,
            AdapterEvent::RestoreRequest {
                request: request.clone(),
            },
        );
        let given = s.take_request(sid, |r| matches!(r, Request::Restore { .. }));
        let Some(Request::Restore { project, .. }) = given else {
            panic!("{given:?}");
        };
        s.event(sid, AdapterEvent::Restored { request, bytes: 9 });
        project
    };
    let project = back(&mut s, &alpha, Some(turn.clone())).unwrap();
    assert_eq!(project.guide.as_deref(), Some("whole guide of alpha"));
    s.complete(&alpha, &turn, "ALIGNED again");
    ask(&mut s, 3, Some("alpha"), "three");
    let (turn, _, guide) = begin(&mut s, &alpha);
    assert!(guide.unwrap().guide.is_none(), "it is not given twice");
    s.complete(&alpha, &turn, "fine");
    assert!(back(&mut s, &main, None).is_none());
}

/// Another harness for the being is another for its projects, each when its
/// own turn ends; and a session that serves no more is renewed on request.
#[test]
fn a_projects_session_changes_when_it_is_at_rest() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    let renew = |of: &str| ControllerOp::Project {
        renew: Some(of.into()),
    };
    words(call(&mut s, &main, None, renew("beta"))).unwrap_err();
    let said = words(call(&mut s, &main, None, renew("alpha"))).unwrap();
    assert!(said.contains("once nothing runs"), "{said}");
    ask(&mut s, 2, Some("alpha"), "two");
    assert_eq!(view(&s, "alpha").session.as_ref(), Some(&alpha));
    s.complete(&alpha, &turn, "ALIGNED");
    assert!(!s.ended.contains(&alpha), "nobody asked what it runs");
    rests(&mut s, &alpha, None);
    assert!(s.ended.contains(&alpha) && waits(&s, &alpha));
    s.exit(&alpha);
    let second = up(&mut s, "alpha");
    assert_ne!(second, alpha);
    let (_, seed) = s.seeds.last().unwrap();
    let seed = seed.clone().unwrap();
    assert!(seed.contains("project alpha alone") && seed.contains(&format!("native-{alpha}")));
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

/// With nothing to do for as long as the setting says, a project's harness
/// ends and is not started again; its next request takes the same session up.
/// The main conversation's stays.
#[test]
fn a_projects_harness_at_rest_is_ended_and_starts_with_its_next_request() {
    let (mut s, main) = arbiter(3);
    let rest = s.core.config().project_rest_ms;
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    // A turn that takes longer is no rest.
    let quarter = rest / 4;
    for _ in 0..3 {
        s.advance(quarter);
    }
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "ruled");
    s.advance(quarter);
    // Nor is what its harness runs by itself.
    let works = |s: &mut Sim, tasks: &[&str]| {
        let tasks = tasks.iter().map(ToString::to_string).collect();
        s.event(
            &alpha,
            AdapterEvent::Background {
                reading: Vec::new(),
                tasks,
                ids: Vec::new(),
                ended: Vec::new(),
                told: Vec::new(),
            },
        );
    };
    works(&mut s, &["make"]);
    s.advance(2 * rest);
    assert!(s.ended.is_empty());
    works(&mut s, &[]);
    let (turn, _, _) = begin(&mut s, &alpha);
    let mut op = report(ReportState::Done, "made");
    if let ControllerOp::Report { commission, .. } = &mut op {
        *commission = s.obs().consultations[0].id.0.clone();
    }
    call(&mut s, &alpha, Some(&turn), op);
    s.complete(&alpha, &turn, "it is made");
    s.advance(quarter);
    assert!(s.ended.is_empty() && view(&s, "alpha").resident);
    for _ in 0..5 {
        s.advance(quarter);
    }
    assert!(s.ended.is_empty(), "nobody asked what it runs");
    rests(&mut s, &alpha, None);
    s.advance(10);
    assert_eq!(s.ended, std::slice::from_ref(&alpha));
    let started = s.started.len();
    s.exit(&alpha);
    s.advance(rest);
    assert_eq!(s.started.len(), started, "nothing asks for it");
    assert!(!view(&s, "alpha").resident);
    ask(&mut s, 2, Some("alpha"), "two");
    assert_eq!(up(&mut s, "alpha"), alpha);
    let native = Some(format!("native-{alpha}"));
    assert_eq!(s.resumed.last(), Some(&(alpha.clone(), native)));
    let (_, _, guide) = begin(&mut s, &alpha);
    assert!(guide.unwrap().guide.is_none(), "the session has it");
    s.say("s", "you are there?");
    s.serve(&main, "yes");
}

/// The harness no longer has the history of a project's session: it begins
/// again by itself, once, with the guide; its answer and its main
/// conversation's person say so. A new one that does not open either is a
/// failure like any other.
#[test]
fn a_history_that_is_gone_is_begun_again_once_and_told() {
    let (mut s, main) = arbiter(3);
    s.say("s", "hello");
    s.serve(&main, "hi");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "ruled");
    s.exit(&alpha);
    ask(&mut s, 2, Some("alpha"), "two");
    let gone = |s: &mut Sim, sid: &SessionId| {
        s.describe(sid);
        assert!(s.take_open(sid));
        s.event(
            sid,
            AdapterEvent::OpenFailed {
                holder: None,
                reason: "no such session".into(),
                ended: true,
                gone: true,
                waits: false,
                account: false,
            },
        );
        s.exit(sid);
    };
    gone(&mut s, &alpha);
    let second = view(&s, "alpha").session.unwrap();
    assert_ne!(second, alpha);
    let told = posts(&s, DeliveryKind::Notice);
    let told: Vec<_> = told.iter().filter(|n| n.contains("history")).collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("alpha"), "{told:?}");
    // The new one does not open either: no third.
    gone(&mut s, &second);
    assert_eq!(view(&s, "alpha").session.as_ref(), Some(&second));
    s.advance(600_000);
    s.boot(&second);
    let (_, seed) = s.seeds.last().unwrap();
    assert!(seed.as_ref().unwrap().contains("is gone"));
    for (n, says) in [(0, true), (1, false)] {
        if n == 1 {
            ask(&mut s, 3, Some("alpha"), "three");
        }
        let (turn, _, guide) = begin(&mut s, &second);
        assert_eq!(guide.unwrap().guide.is_some(), says);
        s.complete(&second, &turn, "ruled again");
        let said = s.obs().turns.pop().unwrap().provenance;
        let said = serde_json::to_string(&said).unwrap();
        assert_eq!(said.contains("history of this conversation is gone"), says);
    }
    assert!(s.obs().originals.iter().all(|o| o.phase == Phase::Answered));
}

/// The settings give a conversation that works its first project: it changes
/// nothing of what is open, which is named once to its person, and then by
/// itself with a new session. Meanwhile the project has its own conversation.
#[test]
fn a_first_project_comes_when_nothing_is_open() {
    let (mut s, main) = arbiter(3);
    s.say("s", "work");
    let (turn, _, guide) = begin(&mut s, &main);
    assert!(guide.is_none());
    // Again at each start of the entry: told once.
    give(&mut s, Some("beta"));
    give(&mut s, Some("beta"));
    let told = posts(&s, DeliveryKind::Notice);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("Open: a turn runs"), "{told:?}");
    let stands = s.core.project_stands(&c("s"));
    assert_eq!((stands.project, stands.open.len()), (None, 2));
    // What names beta has beta's own conversation until then.
    ask(&mut s, 1, Some("beta"), "for beta");
    let beta = up(&mut s, "beta");
    s.serve(&beta, "done for beta");
    s.complete(&main, &turn, "worked");
    let last = s.obs().turns;
    let last = last.iter().find(|t| t.id == turn).unwrap();
    assert!(last.project.is_none());
    rests(&mut s, &main, None);
    assert!(s.ended.contains(&main));
    s.exit(&main);
    let stands = s.core.project_stands(&c("s"));
    assert_eq!(stands.project.as_deref(), Some("beta"));
    assert!(stands.wanted.is_none() && stands.open.is_empty());
    let second = s.obs().conversations[0].session.clone().unwrap();
    assert_ne!(second, main);
    s.boot(&second);
    s.say("s", "and now?");
    let (_, _, guide) = begin(&mut s, &second);
    let guide = guide.unwrap();
    assert_eq!((guide.id.as_str(), guide.guide.is_some()), ("beta", true));
}

/// A project is for good: another, or none, is refused with its reason, and
/// nothing changes. So it is before the conversation did anything, once it
/// worked, and while its first project waits for what is open.
#[test]
fn a_conversation_keeps_its_project() {
    #[derive(Debug, PartialEq)]
    enum When {
        New,
        Worked,
        Waits,
    }
    for when in [When::New, When::Worked, When::Waits] {
        let (mut s, main) = arbiter(3);
        if when == When::Waits {
            s.say("s", "work");
            begin(&mut s, &main);
        }
        give(&mut s, Some("alpha"));
        if when == When::Worked {
            s.say("s", "work");
            s.serve(&main, "done");
        }
        let stands = |s: &Sim| {
            let at = s.core.project_stands(&c("s"));
            let told = s.obs().deliveries.len();
            (at.project, at.wanted, at.open, told, s.obs().conversations)
        };
        let before = format!("{:?}", stands(&s));
        for given in [None, Some("beta")] {
            let t = s.t();
            let given = given.map(String::from);
            let why = s.core.set_project(t, &c("s"), given).unwrap_err();
            let why = why.to_string();
            assert!(why.contains("is for project alpha"), "{when:?}: {why}");
            s.drain();
            assert_eq!(format!("{:?}", stands(&s)), before, "{when:?}");
        }
        give(&mut s, Some("alpha"));
        assert_eq!(format!("{:?}", stands(&s)), before, "{when:?}");
    }
    // One that never had any has none.
    let (mut s, _main) = arbiter(3);
    give(&mut s, None);
    assert!(s.core.project_stands(&c("s")).project.is_none());
}

/// The owner's settings give the asked conversation a project.
fn give(s: &mut Sim, project: Option<&str>) {
    let t = s.t();
    s.core
        .set_project(t, &c("s"), project.map(Into::into))
        .unwrap();
    s.drain();
}

/// The first one, with nothing open: the session after it, up, and its seed.
fn moved(s: &mut Sim, from: &SessionId, project: &str) -> (SessionId, String) {
    give(s, Some(project));
    s.advance(10);
    rests(s, from, None);
    s.exit(from);
    assert_eq!(s.core.project_of(&c("s")).as_deref(), Some(project));
    let next = s.obs().conversations[0].session.clone().unwrap();
    assert_ne!(&next, from);
    s.boot(&next);
    let seed = s.seeds.iter().rev().find(|(of, _)| of == &next);
    (next.clone(), seed.unwrap().1.clone().unwrap_or_default())
}

/// What a session is given back when its harness compacted.
fn given_back(s: &mut Sim, sid: &SessionId) -> String {
    s.event(sid, AdapterEvent::Compacted { turn: None });
    let request = RequestId::new("back");
    let asked = request.clone();
    s.event(sid, AdapterEvent::RestoreRequest { request: asked });
    let given = s.take_request(sid, |r| matches!(r, Request::Restore { .. }));
    let Some(Request::Restore { continuity, .. }) = given else {
        panic!("{given:?}");
    };
    s.event(sid, AdapterEvent::Restored { request, bytes: 9 });
    continuity.unwrap_or_default()
}

/// A conversation that worked before it had a project: what was said then goes
/// with it, after a compaction and in its first session, and that session can
/// be bound again.
#[test]
fn what_was_before_its_project_goes_with_a_conversation() {
    let mut able = caps();
    able.compaction = Some(CompactionSupport { at_once: true });
    let mut s = Sim::with(with(3), Store::memory().unwrap(), able);
    let first = s.conversation("s", "x");
    s.say("s", "the words of before");
    s.serve(&first, "said before");
    let (alpha, seed) = moved(&mut s, &first, "alpha");
    assert!(seed.contains(&format!("native-{first}")), "{seed}");
    s.say("s", "the words of alpha");
    s.serve(&alpha, "said for alpha");
    let back = given_back(&mut s, &alpha);
    assert!(
        back.contains("words of before") && back.contains("words of alpha"),
        "{back}"
    );
    s.exit(&alpha);
    let by = Author::Module {
        name: "operator".into(),
    };
    let t = s.t();
    let bound = s.core.bind_session(t, &c("s"), &first, by, "go on".into());
    s.drain();
    s.boot(&bound.unwrap());
    assert_eq!(s.resumed.last().unwrap().1, Some(format!("native-{first}")));
}

/// A conversation that did nothing itself is not given the project of one it
/// keeps, which works: that one goes on, and is asked what is next.
#[test]
fn a_conversation_that_did_nothing_waits_for_the_one_it_keeps() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    give(&mut s, Some("alpha"));
    assert_eq!(s.core.project_of(&c("s")), None);
    let open = s.core.project_stands(&c("s")).open;
    assert!(
        open.iter().all(|o| o.starts_with("project alpha: ")) && !open.is_empty(),
        "{open:?}"
    );
    ask(&mut s, 2, Some("alpha"), "two");
    assert!(waits(&s, &main), "two histories of alpha");
    // The second request went into the turn that runs, or comes after it.
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "done");
    assert_eq!(s.core.project_of(&c("s")), None);
    let (turn, _, _) = begin(&mut s, &alpha);
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "and two");
    s.advance(10);
    rests(&mut s, &main, None);
    s.exit(&main);
    assert_eq!(s.core.project_of(&c("s")).as_deref(), Some("alpha"));
}

/// A request held for later goes to the project's conversation when its time
/// comes, and a conversation is not handed over while one of them works.
#[test]
fn a_held_request_keeps_its_project_and_a_handover_waits_for_it() {
    let (mut s, main) = arbiter(3);
    s.say("s", "later, ask alpha");
    let (turn, _, _) = begin(&mut s, &main);
    let op = ControllerOp::HeldConsult {
        to: c(""),
        question: "is it time?".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Shared,
        project: Some("alpha".into()),
        when: vec![HoldCondition::Time { after_ms: 60_000 }],
        until_ms: 3_600_000,
    };
    words(call(&mut s, &main, Some(&turn), op)).unwrap();
    s.complete(&main, &turn, "it will be asked");
    s.advance(61_000);
    let watches = std::mem::take(&mut s.watches);
    assert!(watches.is_empty(), "a time asks nobody");
    let alpha = up(&mut s, "alpha");
    let (turn, inputs, _) = begin(&mut s, &alpha);
    assert!(inputs[0].text.contains("is it time?"));
    let t = s.t();
    assert!(s.core.end_writer(t, &c("s")).is_err());
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "it is");
    s.serve(&main, "alpha says it is time");
}

/// What was found in #1924: the project changed in the middle of a turn, and
/// a request that left after that was another project's. Now nothing that is
/// born in the turn, nor what comes back to it, has any but the one its
/// conversation has: here none, and its first one waits.
#[test]
fn a_change_in_the_middle_of_a_turn_reaches_nothing_born_in_it() {
    let (mut s, main) = arbiter(3);
    s.conversation("o", "y");
    let t = s.t();
    s.core.set_reachable(t, &c("s"), vec![c("o")]).unwrap();
    s.say("s", "work");
    let (turn, _, _) = begin(&mut s, &main);
    let t = s.t();
    s.core.set_project(t, &c("s"), Some("beta".into())).unwrap();
    s.drain();
    words(call(
        &mut s,
        &main,
        Some(&turn),
        consult("o", "is it right?", None),
    ))
    .unwrap();
    let sent = s.obs().consultations.remove(0);
    assert_eq!((sent.to, sent.project), (c("o"), None));
    assert!(sent.left_at.is_none());
    s.complete(&main, &turn, "asked");
    // The answer comes to the project that asked, before any change.
    let other = SessionId::new("o~1");
    let (answers, _, _) = begin(&mut s, &other);
    call(
        &mut s,
        &other,
        Some(&answers),
        report(ReportState::Done, ""),
    );
    s.complete(&other, &answers, "it is");
    let (turn, _, guide) = begin(&mut s, &main);
    assert!(guide.is_none());
    s.complete(&main, &turn, "it is right");
    let open = s.core.project_stands(&c("s")).open;
    rests(&mut s, &main, None);
    assert!(s.ended.contains(&main), "nothing is open: {open:?}");
}

// ---- the ways back and the edges (review of #2014) ------------------------

/// Changes one stored document, as an earlier release would leave it.
fn edited(path: &Path, id: &str, edit: impl Fn(&mut serde_json::Value)) {
    let db = rusqlite::Connection::open(path).unwrap();
    let read = "SELECT body FROM docs WHERE kind='conversation' AND id=?1";
    let body: String = db.query_row(read, [id], |r| r.get(0)).unwrap();
    let mut v = serde_json::from_str(&body).unwrap();
    edit(&mut v);
    let write = "UPDATE docs SET body=?2 WHERE kind='conversation' AND id=?1";
    assert_eq!(db.execute(write, [id, &v.to_string()]).unwrap(), 1);
}

/// A project that did its work and is at rest.
fn at_rest(path: &Path) -> (Sim, SessionId) {
    let mut s = Sim::with(with(3), Store::open(path).unwrap(), caps());
    let main = s.conversation("s", "x");
    s.say("s", "hello");
    s.serve(&main, "hi");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "ruled");
    assert!(s.core.project_work(&c("s")).is_empty());
    (s, alpha)
}

/// An earlier release knows nothing of the projects: a Stop that a person
/// lifts there is lifted for them too.
#[test]
fn a_resume_in_an_earlier_release_reaches_the_projects() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let (mut s, alpha) = at_rest(&path);
    let t = s.t();
    s.core.stop(t, &c("s"), &human()).unwrap();
    s.drain();
    assert!(view(&s, "alpha").stopped);
    let now = s.now;
    drop(s);
    edited(&path, "s", |v| v["stop"] = serde_json::Value::Null);
    let mut s = again(&path, now);
    assert!(!view(&s, "alpha").stopped);
    ask(&mut s, 2, Some("alpha"), "two");
    s.boot(&alpha);
    s.serve(&alpha, "ruled again");
}

/// And one made there holds them, where none was ever made here.
#[test]
fn a_stop_in_an_earlier_release_holds_the_projects() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let (mut s, alpha) = at_rest(&path);
    let (at, now) = (s.t(), s.now);
    drop(s);
    let stop = serde_json::json!({ "by": human(), "at": at, "confirmed_at": at });
    edited(&path, "s", |v| v["stop"] = stop.clone());
    let mut s = again(&path, now);
    s.boot(&SessionId::new("s~1"));
    ask(&mut s, 2, Some("alpha"), "two");
    s.advance(3_600_000);
    assert!(s.started.iter().all(|(sid, _)| sid != &alpha));
    assert!(view(&s, "alpha").stopped);
    let t = s.t();
    s.core.resume_as(t, &c("s"), human()).unwrap();
    s.drain();
    s.boot(&alpha);
    s.serve(&alpha, "ruled again");
}

/// The reminder of a request whose turn was cut says so, whatever the core
/// told whoever asked since, until its conversation says where it stands.
#[test]
fn the_reminder_of_a_cut_turn_says_it_may_have_done_part() {
    let part = "was cut, and may have done part of it";
    for reported in [false, true] {
        let (mut s, main) = arbiter(3);
        s.say("s", "hello");
        s.serve(&main, "hi");
        ask(&mut s, 1, Some("alpha"), "publish it");
        let alpha = up(&mut s, "alpha");
        let (turn, _, _) = begin(&mut s, &alpha);
        if reported {
            let op = report(ReportState::Progress, "half of it");
            call(&mut s, &alpha, Some(&turn), op);
        }
        s.outcome(&alpha, &turn, TurnResult::Uncertain);
        let open = view(&s, "alpha").open;
        let named = |o: &String| o.ends_with("(not known how it ended)");
        assert_eq!(open.iter().filter(|o| named(o)).count(), 1, "{open:?}");
        s.exit(&alpha);
        s.advance(400_000);
        s.boot(&alpha);
        let (turn, inputs, _) = begin(&mut s, &alpha);
        assert!(inputs[0].text.contains("Reminder 1"), "{inputs:?}");
        assert!(inputs[0].text.contains(part), "{inputs:?}");
        let op = ControllerOp::Report {
            commission: "r1".into(),
            state: ReportState::Progress,
            text: "it waits for the build".into(),
        };
        call(&mut s, &alpha, Some(&turn), op);
        s.complete(&alpha, &turn, "it waits");
        s.advance(400_000);
        let (_, inputs, _) = begin(&mut s, &alpha);
        let text = &inputs[0].text;
        assert!(text.contains("Reminder 2") && text.contains("you reported progress"));
        assert!(!text.contains(part), "{text}");
    }
}

/// A message that ended with no answer, however old, holds no first project.
#[test]
fn an_old_unanswered_message_holds_no_first_project() {
    let (mut s, main) = arbiter(3);
    s.say("s", "work");
    let (turn, _, _) = begin(&mut s, &main);
    s.stop_early(&main, &turn, None, ("max_tokens", false));
    s.say("s", "again");
    s.serve(&main, "done");
    give(&mut s, Some("beta"));
    s.exit(&main);
    let stands = s.core.project_stands(&c("s"));
    assert_eq!(stands.project.as_deref(), Some("beta"), "{:?}", stands.open);
}

/// Nor the way back, where its commission was reported done.
#[test]
fn an_unanswered_request_reported_done_is_not_open() {
    let (mut s, _main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.stop_early(&alpha, &turn, None, ("max_tokens", false));
    let work = s.core.project_work(&c("s"));
    assert!(work.is_empty(), "{work:?}");
}

/// The session of a project that does not open is tried with its next
/// request, also where the one it was opened for is gone; and the person is
/// told the way out that there is.
#[test]
fn a_session_that_did_not_open_is_tried_with_the_next_request() {
    let (mut s, main) = arbiter(3);
    s.say("s", "hello");
    s.serve(&main, "hi");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "ruled");
    s.exit(&alpha);
    ask(&mut s, 2, Some("alpha"), "two");
    let fails = |s: &mut Sim| {
        s.describe(&alpha);
        assert!(s.take_open(&alpha));
        s.event(
            &alpha,
            AdapterEvent::OpenFailed {
                holder: None,
                reason: "no network".into(),
                ended: true,
                gone: false,
                waits: false,
                account: false,
            },
        );
    };
    fails(&mut s);
    for _ in 0..3 {
        let ended = s.ended.len();
        while s.ended.len() == ended {
            s.advance(60_000);
        }
        s.exit(&alpha);
        fails(&mut s);
    }
    let told = posts(&s, DeliveryKind::Notice);
    let told: Vec<_> = told
        .iter()
        .filter(|n| n.contains("does not open"))
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("renew project alpha"), "{told:?}");
    let t = s.t();
    assert!(s.core.commission_released(t, &c("s"), "r2", true).unwrap());
    s.drain();
    let ended = s.ended.len();
    while s.ended.len() == ended {
        s.advance(60_000);
    }
    s.exit(&alpha);
    let started = s.started.len();
    ask(&mut s, 3, Some("alpha"), "three");
    assert_eq!(s.started.len(), started + 1);
    s.boot(&alpha);
    s.serve(&alpha, "ruled again");
}

/// Nor does one stay shut for a probe that failed: the worker its next
/// request starts is probed again.
#[test]
fn a_session_whose_probe_failed_is_tried_with_the_next_request() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, alpha) = at_rest(&dir.path().join("core.sqlite"));
    s.exit(&alpha);
    s.version = "v2".into();
    ask(&mut s, 2, Some("alpha"), "two");
    let probed = |s: &mut Sim, healthy| {
        s.describe(&alpha);
        let asked = s.take_request(&alpha, |r| matches!(r, Request::Probe));
        assert!(asked.is_some(), "it is not probed");
        let result = ProbeResult {
            healthy,
            version: "v2".into(),
            identity: IdentityCheck::Attestation {
                identity: "b@e".into(),
            },
            quota: None,
            writer_yielded: None,
        };
        s.event(&alpha, AdapterEvent::Probed { result });
    };
    probed(&mut s, false);
    let t = s.t();
    assert!(s.core.commission_released(t, &c("s"), "r2", true).unwrap());
    s.drain();
    let ended = s.ended.len();
    while s.ended.len() == ended {
        s.advance(60_000);
    }
    s.exit(&alpha);
    s.advance(3_600_000);
    let started = s.started.len();
    ask(&mut s, 3, Some("alpha"), "three");
    assert_eq!(s.started.len(), started + 1);
    // One that fails again is tried later, not at once.
    probed(&mut s, false);
    s.exit(&alpha);
    assert_eq!(s.started.len(), started + 1);
    s.advance(3_600_000);
    assert_eq!(s.started.len(), started + 2);
    probed(&mut s, true);
    assert!(s.take_open(&alpha), "not opened once its probe passed");
}

/// A history that is gone before any turn of it ended is begun again too,
/// once.
#[test]
fn a_history_that_is_gone_before_it_served_is_begun_again() {
    let (mut s, main) = arbiter(3);
    s.say("s", "hello");
    s.serve(&main, "hi");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.exit(&alpha);
    s.describe(&alpha);
    assert!(s.take_open(&alpha));
    s.event(
        &alpha,
        AdapterEvent::OpenFailed {
            holder: None,
            reason: "no such session".into(),
            ended: true,
            gone: true,
            waits: false,
            account: false,
        },
    );
    let second = view(&s, "alpha").session.unwrap();
    assert_ne!(second, alpha);
    s.boot(&second);
    s.serve(&second, "ruled");
}

/// A project's conversation is where its parent is, and is an arbiter if that
/// one is, also what was made before the change.
#[test]
fn a_project_follows_its_parent() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "ruled");
    let t = s.t();
    s.core.set_arbiter(t, &c("s"), true).unwrap();
    s.core.relocate(t, &c("s"), "/w/elsewhere".into()).unwrap();
    s.drain();
    let moved = |s: &mut Sim, sid: &SessionId| {
        let workspace = "/w/elsewhere".into();
        s.event(sid, AdapterEvent::Relocated { workspace });
    };
    moved(&mut s, &main);
    // Its worker is replaced at rest; the native session is still where it
    // was, and moves from there before it works.
    rests(&mut s, &alpha, None);
    assert!(s.ended.contains(&alpha));
    s.exit(&alpha);
    let child = c("s#alpha");
    let old = s.core.workspace(&child);
    assert_ne!(old.as_deref(), Some("/w/elsewhere"));
    ask(&mut s, 2, Some("alpha"), "two");
    s.describe(&alpha);
    let open = s.sent.iter().find_map(|(of, r)| match r {
        Request::Open { workspace, .. } if of == &alpha => Some(workspace.clone()),
        _ => None,
    });
    assert_eq!(open, old);
    s.boot(&alpha);
    assert!(
        s.take_request(
            &alpha,
            |r| matches!(r, Request::Relocate { workspace } if workspace == "/w/elsewhere")
        )
        .is_some()
    );
    moved(&mut s, &alpha);
    assert_eq!(s.core.workspace(&child).as_deref(), Some("/w/elsewhere"));
    // An arbiter's: it passes nothing on.
    let (turn, _, _) = begin(&mut s, &alpha);
    let op = consult("o", "is it right?", None);
    let refused = call(&mut s, &alpha, Some(&turn), op);
    assert!(
        matches!(refused, ControllerReply::Refused { .. }),
        "{refused:?}"
    );
    s.complete(&alpha, &turn, "ruled again");
    s.exit(&alpha);
    ask(&mut s, 3, Some("alpha"), "three");
    s.boot(&alpha);
    assert!(
        s.take_request(&alpha, |r| matches!(r, Request::Relocate { .. }))
            .is_none()
    );
}

/// A project's conversation works where its parent is, or not at all: where
/// its session did not follow, no turn runs in the old directory, and it is
/// tried again as one that does not open. An adapter of an earlier release
/// says nothing of a move that its harness did not confirm (`told`).
#[test]
fn a_project_that_did_not_follow_its_parent_serves_nothing() {
    for told in [true, false] {
        let (mut s, main) = arbiter(3);
        s.say("s", "hello");
        s.serve(&main, "hi");
        ask(&mut s, 1, Some("alpha"), "one");
        let alpha = up(&mut s, "alpha");
        s.serve(&alpha, "ruled");
        let there = || "/w/elsewhere".to_string();
        let moves =
            |r: &Request| matches!(r, Request::Relocate { workspace } if *workspace == there());
        let t = s.t();
        s.core.relocate(t, &c("s"), there()).unwrap();
        s.drain();
        s.event(&main, AdapterEvent::Relocated { workspace: there() });
        s.exit(&alpha);
        s.ended.clear();
        s.sent.clear();
        let asked = ask(&mut s, 2, Some("alpha"), "two");
        for _ in 0..3 {
            s.boot(&alpha);
            assert!(s.take_request(&alpha, moves).is_some());
            // The turn is asked for behind the move.
            let (turn, _) = s.take_prepare(&alpha).expect("a prepare");
            if told {
                s.event(
                    &alpha,
                    AdapterEvent::RelocateFailed {
                        reason: "the harness did not confirm the move".into(),
                        workspace: Some(there()),
                    },
                );
            }
            s.event(&alpha, AdapterEvent::Prepared { turn });
            let commits = |r: &Request| matches!(r, Request::Commit { .. });
            assert!(s.take_request(&alpha, commits).is_none(), "told: {told}");
            let drops = |r: &Request| matches!(r, Request::Interrupt { .. });
            assert!(s.take_request(&alpha, drops).is_some());
            assert_eq!(s.outcome_of(&asked), "queued");
            assert_eq!(s.core.workspace(&c("s#alpha")).as_deref(), Some("/w/s"));
            // Its worker is replaced as any other: on its adapter's word.
            until_asked(&mut s, &alpha);
            assert!(s.ended.is_empty());
            s.event(&alpha, AdapterEvent::Rests { runs: None });
            assert!(s.ended.contains(&alpha));
            s.ended.clear();
            s.started.clear();
            s.exit(&alpha);
            while s.started.is_empty() {
                s.advance(1_000);
            }
        }
        // Said once, with the way out that there is.
        let notices = posts(&s, DeliveryKind::Notice);
        let shut: Vec<_> = (notices.iter())
            .filter(|n| {
                n.contains("does not open") && n.contains("could not follow to /w/elsewhere")
            })
            .collect();
        assert_eq!(shut.len(), 1, "{notices:?}");
        s.boot(&alpha);
        assert!(s.take_request(&alpha, moves).is_some());
        s.event(&alpha, AdapterEvent::Relocated { workspace: there() });
        assert_eq!(s.core.workspace(&c("s#alpha")), Some(there()));
        s.serve(&alpha, "ruled again");
        let again = posts(&s, DeliveryKind::Notice);
        assert!(
            again.iter().any(|n| n.contains("is open again")),
            "{again:?}"
        );
    }
}

/// Nor does one that was being opened as its parent moved: it opened where
/// that one was.
#[test]
fn a_project_opened_during_its_parents_move_follows_too() {
    let (mut s, main) = arbiter(3);
    let t = s.t();
    s.core.relocate(t, &c("s"), "/w/elsewhere".into()).unwrap();
    s.drain();
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = view(&s, "alpha").session.unwrap();
    s.describe(&alpha);
    let workspace = "/w/elsewhere".to_string();
    s.event(&main, AdapterEvent::Relocated { workspace });
    assert_eq!(s.core.workspace(&c("s#alpha")).as_deref(), Some("/w/s"));
}

fn asked_rest(s: &mut Sim, sid: &SessionId) -> bool {
    let asked = s.take_request(sid, |r| matches!(r, Request::Rest));
    asked.is_some()
}

fn until_asked(s: &mut Sim, sid: &SessionId) {
    for _ in 0..600 {
        if asked_rest(s, sid) {
            return;
        }
        s.advance(1_000);
    }
    panic!("{sid} was not asked whether it rests");
}

/// The conversation is in another directory: its project's session, open, is
/// to follow.
fn elsewhere(s: &mut Sim, main: &SessionId) {
    let workspace = "/w/elsewhere".to_string();
    let t = s.t();
    s.core.check_relocate(&c("s")).unwrap();
    s.core.relocate(t, &c("s"), workspace.clone()).unwrap();
    s.drain();
    s.event(main, AdapterEvent::Relocated { workspace });
}

/// The third review of the move: a terminal of which the core has no list. Its
/// parent moves, and the project's harness is not ended for it; what is asked
/// waits where it is seen, and it follows once, after the terminal.
#[test]
fn a_project_that_runs_what_only_its_adapter_knows_follows_after_it() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "ruled");
    elsewhere(&mut s, &main);
    assert!(!s.ended.contains(&alpha), "ended on no word");
    let asked = ask(&mut s, 2, Some("alpha"), "two");
    for _ in 0..20 {
        rests(&mut s, &alpha, Some("background work: sleep 600"));
        assert!(!s.ended.contains(&alpha), "its terminal was cut");
        assert!(s.take_prepare(&alpha).is_none(), "it works where it was");
        assert_eq!(s.outcome_of(&asked), "queued");
        let waits = view(&s, "alpha").waits_for.unwrap();
        assert!(waits.contains("sleep 600"), "{waits}");
        assert!(index(&mut s, &main).contains("sleep 600"));
        s.advance(5_000);
    }
    rests(&mut s, &alpha, None);
    assert_eq!(s.ended.iter().filter(|e| **e == alpha).count(), 1);
    s.exit(&alpha);
    s.boot(&alpha);
    let workspace = "/w/elsewhere".to_string();
    s.event(&alpha, AdapterEvent::Relocated { workspace });
    s.serve(&alpha, "ruled there");
    assert!(!asked_rest(&mut s, &alpha), "it is to be replaced again");
}

/// Whoever kept a project's session from opening keeps it no more once it
/// opened, also while it is still to follow its parent.
#[test]
fn a_project_that_opened_and_is_to_move_is_kept_by_nobody() {
    let (mut s, main) = arbiter(3);
    s.say("s", "hello");
    s.serve(&main, "hi");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "ruled");
    s.exit(&alpha);
    elsewhere(&mut s, &main);
    ask(&mut s, 2, Some("alpha"), "two");
    let holder = Holder {
        pid: 7,
        start: 1,
        stopped: false,
        proven: true,
    };
    s.event(
        &alpha,
        AdapterEvent::OpenFailed {
            holder: Some(holder.clone()),
            reason: "process 7 keeps it".into(),
            ended: false,
            account: false,
            gone: false,
            waits: true,
        },
    );
    assert_eq!(view(&s, "alpha").held_by, Some(holder));
    s.boot(&alpha);
    let seen = view(&s, "alpha");
    assert_eq!((seen.held_by, seen.failed_opens), (None, 1));
    let workspace = "/w/elsewhere".to_string();
    s.event(&alpha, AdapterEvent::Relocated { workspace });
    s.serve(&alpha, "ruled there");
    assert_eq!(view(&s, "alpha").failed_opens, 0);
}

/// One that never says whether it rests, and one from before the question
/// (1.27): it is not ended, at no retry either, and that is seen, in the
/// conversation and as a session that does not open.
#[test]
fn a_project_whose_adapter_says_nothing_is_not_ended_and_is_seen() {
    for minor in [30, 26] {
        let (mut s, main) = arbiter(3);
        s.contract = ContractVersion { major: 1, minor };
        s.say("s", "hello");
        s.serve(&main, "hi");
        ask(&mut s, 1, Some("alpha"), "one");
        let alpha = up(&mut s, "alpha");
        s.serve(&alpha, "ruled");
        elsewhere(&mut s, &main);
        let asked = ask(&mut s, 2, Some("alpha"), "two");
        for _ in 0..240 {
            s.advance(30_000);
        }
        assert!(!s.ended.contains(&alpha), "ended on no word");
        assert!(s.take_prepare(&alpha).is_none(), "it works where it was");
        assert_eq!(s.outcome_of(&asked), "queued");
        assert_eq!(asked_rest(&mut s, &alpha), minor == 30);
        let seen = view(&s, "alpha");
        let waits = seen.waits_for.unwrap();
        assert!(
            waits.contains("does not say") && waits.contains("so far"),
            "{waits}"
        );
        assert!(seen.failed_opens >= 3, "no alert: {}", seen.failed_opens);
        let notices = posts(&s, DeliveryKind::Notice);
        let told = notices.iter().filter(|n| n.contains("does not say"));
        assert_eq!(told.count(), 1, "{notices:?}");
        // Its late word counts, and so does an adapter that ends by itself.
        if minor == 30 {
            s.event(&alpha, AdapterEvent::Rests { runs: None });
            assert!(s.ended.contains(&alpha));
        }
        s.exit(&alpha);
        s.contract.minor = 30;
        s.boot(&alpha);
        let workspace = "/w/elsewhere".to_string();
        s.event(&alpha, AdapterEvent::Relocated { workspace });
        s.serve(&alpha, "ruled there");
        assert_eq!(view(&s, "alpha").failed_opens, 0);
    }
}

/// Nor is one ended at the retry of a move that failed, while it runs
/// something.
#[test]
fn a_retry_of_a_projects_move_cuts_nothing() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "ruled");
    elsewhere(&mut s, &main);
    rests(&mut s, &alpha, None);
    s.exit(&alpha);
    s.ended.clear();
    ask(&mut s, 2, Some("alpha"), "two");
    s.boot(&alpha);
    s.event(
        &alpha,
        AdapterEvent::RelocateFailed {
            reason: "a move would end what still runs: sleep 600".into(),
            workspace: Some("/w/elsewhere".into()),
        },
    );
    let (turn, _) = s.take_prepare(&alpha).expect("a prepare");
    s.event(&alpha, AdapterEvent::Prepared { turn });
    let mut heard = 0;
    for _ in 0..600 {
        s.advance(1_000);
        if asked_rest(&mut s, &alpha) {
            heard += 1;
            let runs = Some("background work: sleep 600".to_string());
            s.event(&alpha, AdapterEvent::Rests { runs });
        }
        assert!(!s.ended.contains(&alpha), "its terminal was cut");
    }
    assert!(heard > 3, "asked {heard} times");
    until_asked(&mut s, &alpha);
    s.event(&alpha, AdapterEvent::Rests { runs: None });
    assert!(s.ended.contains(&alpha));
}

/// A model or an effort that a person chose is the projects' too: each worker
/// is replaced once it is at rest.
#[test]
fn a_restart_at_rest_is_of_the_projects_too() {
    let (mut s, main) = arbiter(3);
    for (n, project) in [(1, "alpha"), (2, "beta")] {
        ask(&mut s, n, Some(project), "one");
    }
    let (alpha, beta) = (up(&mut s, "alpha"), up(&mut s, "beta"));
    s.serve(&alpha, "ruled");
    let (turn, _, _) = begin(&mut s, &beta);
    let t = s.t();
    s.core.restart_at_rest(t, &c("s")).unwrap();
    s.drain();
    assert!(s.ended.is_empty(), "ended before its adapter said anything");
    rests(&mut s, &main, None);
    rests(&mut s, &alpha, None);
    assert!(s.ended.contains(&main) && s.ended.contains(&alpha));
    assert!(!s.ended.contains(&beta), "its turn runs");
    s.complete(&beta, &turn, "ruled");
    rests(&mut s, &beta, None);
    assert!(s.ended.contains(&beta));
}

/// The release that another is to take over from.
#[derive(Debug, Default)]
struct Link(
    std::sync::atomic::AtomicBool,
    /// What the other release says of projects: 0 it serves them, 1 nothing
    /// yet, 2 it does not.
    std::sync::atomic::AtomicU8,
    /// Which of the next times it is asked it is not wanted any more, and which
    /// it has something to wait for: 0, never.
    [std::sync::atomic::AtomicU32; 2],
);

impl Link {
    /// Whether that time has come, of this one of the two.
    fn changed(&self, which: usize) -> bool {
        let left = self.2[which].load(std::sync::atomic::Ordering::Relaxed);
        if left > 1 {
            self.2[which].store(left - 1, std::sync::atomic::Ordering::Relaxed);
        }
        left == 1
    }
}

impl daimon_core::Successor for Link {
    fn wanted(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed) && !self.changed(0)
    }
    fn waits(&self, _: Option<Order>) -> Option<String> {
        self.changed(1)
            .then(|| "a file that came is being read".into())
    }
    fn closes(&self) -> bool {
        true
    }
    fn serves_projects(&self) -> Option<bool> {
        match self.1.load(std::sync::atomic::Ordering::Relaxed) {
            1 => None,
            said => Some(said == 0),
        }
    }
    fn knows_heard(&self) -> Option<bool> {
        self.serves_projects()
    }
}

fn rests(s: &mut Sim, sid: &SessionId, runs: Option<&str>) {
    let asked = s.take_request(sid, |r| matches!(r, Request::Rest));
    assert!(asked.is_some(), "{sid} was not asked");
    let runs = runs.map(String::from);
    s.event(sid, AdapterEvent::Rests { runs });
}

/// #2017 with #1784: a conversation and those it keeps for projects cross
/// together, and while one works no other is held still.
#[test]
fn it_crosses_with_its_projects_and_none_waits_for_another() {
    let link = Arc::new(Link::default());
    let config = CoreConfig {
        successor: Some(link.clone()),
        ..with(3)
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let parent = s.conversation("s", "x");
    s.boot(&parent);
    ask(&mut s, 1, Some("beta"), "a long one");
    let child = up(&mut s, "beta");
    let (turn, ..) = begin(&mut s, &child);
    link.0.store(true, std::sync::atomic::Ordering::Relaxed);
    s.advance(10);
    assert!(!s.core.leaves());
    // The project works: its parent serves meanwhile.
    s.say("s", "and you?");
    s.serve(&parent, "here");
    assert_eq!(
        s.core.crossing_waits().as_deref(),
        Some("project beta: the turn that runs now")
    );
    // Its harness works on after its turn: the parent is not held either.
    s.complete(&child, &turn, "done");
    s.advance(10);
    rests(&mut s, &parent, None);
    rests(&mut s, &child, Some("a subagent"));
    assert_eq!(
        s.core.crossing_waits().as_deref(),
        Some("project beta: a subagent")
    );
    s.say("s", "still there?");
    s.serve(&parent, "yes");
    // Both at rest: what comes waits for the next release, a request about a
    // project that has no session yet too.
    s.advance(6_000);
    rests(&mut s, &child, None);
    s.advance(10);
    if !s.core.leaves() {
        rests(&mut s, &parent, None);
    }
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
    s.started.clear();
    ask(&mut s, 2, Some("gamma"), "a new one");
    assert!(s.started.is_empty(), "it began a session as it left");
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
}

/// One that rests has no harness: it holds no crossing.
#[test]
fn a_project_with_no_harness_holds_no_crossing() {
    let link = Arc::new(Link::default());
    let config = CoreConfig {
        successor: Some(link.clone()),
        project_rest_ms: 1_000,
        ..with(3)
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let parent = s.conversation("s", "x");
    s.boot(&parent);
    ask(&mut s, 1, Some("beta"), "a short one");
    let child = up(&mut s, "beta");
    s.serve(&child, "done");
    s.advance(2_000);
    s.advance(2_000);
    rests(&mut s, &child, None);
    s.advance(10);
    assert!(s.ended.contains(&child), "its harness stays up");
    s.exit(&child);
    link.0.store(true, std::sync::atomic::Ordering::Relaxed);
    s.advance(10);
    rests(&mut s, &parent, None);
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
}

/// What a session's `history` says.
fn recalled(
    s: &mut Sim,
    sid: &SessionId,
    turn: Option<&TurnId>,
    ask: daimon_core::contract::HistoryAsk,
) -> Result<String, String> {
    let call = RequestId::new("h");
    let (turn, op) = (turn.cloned(), ControllerOp::History(ask));
    s.event(sid, AdapterEvent::ControllerCall { call, turn, op });
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller {
            reply: ControllerReply::History { read, text },
            ..
        }) => read.then_some(text.clone()).ok_or(text),
        other => panic!("no answer: {other:?}"),
    }
}

fn about(query: &str) -> daimon_core::contract::HistoryAsk {
    daimon_core::contract::HistoryAsk {
        query: Some(query.into()),
        ..Default::default()
    }
}

/// A conversation that had none and is given its project still reads all its
/// record when it asks for it, and each session and each thing found says
/// whether it was for that project. What had no project says none.
#[test]
fn what_was_said_for_a_project_is_read_with_its_name() {
    let mut s = Sim::with(with(3), Store::memory().unwrap(), caps());
    let first = s.conversation("s", "x");
    s.say("s", "the harbour of before");
    s.serve(&first, "said before");
    let (alpha, _) = moved(&mut s, &first, "alpha");
    s.say("s", "the harbour in the north");
    let of_alpha = s.serve(&alpha, "said there");
    s.say("s", "and the harbour now?");
    let (turn, ..) = begin(&mut s, &alpha);

    let line = |said: &str, start: &str| {
        let found = said.lines().find(|l| l.contains(start));
        found
            .unwrap_or_else(|| panic!("no {start}: {said}"))
            .to_owned()
    };
    let list = daimon_core::contract::HistoryAsk::default();
    let said = recalled(&mut s, &alpha, Some(&turn), list.clone()).unwrap();
    let of = |sid: &SessionId| line(&said, &format!("- {sid} ("));
    assert!(of(&alpha).ends_with(", for project alpha."), "{said}");
    assert!(!of(&first).contains("for project"), "{said}");

    let found = recalled(&mut s, &alpha, Some(&turn), about("harbour")).unwrap();
    assert!(found.contains("the harbour in the north"), "{found}");
    let head = line(&found, &format!("turn {of_alpha}"));
    assert!(head.contains("for project alpha]"), "{found}");
    let head = line(&found, &format!("[session {first},"));
    assert!(!head.contains("for project"), "{found}");

    let whole = daimon_core::contract::HistoryAsk {
        session: Some(alpha.0.clone()),
        ..list
    };
    let read = recalled(&mut s, &alpha, Some(&turn), whole).unwrap();
    assert!(read.contains("said there"), "{read}");
    assert!(read.contains("for project alpha]"), "{read}");
}

/// #2020 with #1784: the record of a project's conversation is its own. It is
/// stored apart, and neither the parent's, private or not, nor another
/// project's is read there, nor any of theirs in the parent.
#[test]
fn each_reads_its_own_record_and_no_other_of_the_family() {
    use daimon_core::contract::HistoryAsk;
    let dir = tempfile::tempdir().unwrap();
    let config = CoreConfig {
        shown_to: Some(HumanId::new("100")),
        ..with(3)
    };
    let store = Store::open(&dir.path().join("core.sqlite")).unwrap();
    let mut s = Sim::with(config, store, caps());
    let parent = s.conversation("s", "x");
    s.say_as(
        "s",
        "the lantern of the parent",
        Surface::Telegram,
        InputKind::Text,
        human(),
        Audience::Human {
            id: HumanId::new("100"),
        },
    );
    s.serve(&parent, "the lantern is lit here");
    s.say("s", "the lantern for all");
    let of_parent = s.serve(&parent, "a lantern for all");
    let mut kept = Vec::new();
    for (n, project) in [(1, "alpha"), (2, "beta")] {
        ask(
            &mut s,
            n,
            Some(project),
            &format!("the lantern of {project}"),
        );
        let sid = up(&mut s, project);
        let turn = s.serve(&sid, &format!("the lantern rules {project}"));
        kept.push((project, sid, turn));
    }
    let list = HistoryAsk::default;
    for (n, (project, sid, _)) in kept.iter().enumerate() {
        let (other, other_sid, other_turn) = &kept[1 - n];
        ask(
            &mut s,
            10 + u32::try_from(n).unwrap(),
            Some(project),
            "and before?",
        );
        let (turn, ..) = begin(&mut s, sid);
        let said = recalled(&mut s, sid, Some(&turn), about("lantern")).unwrap();
        assert!(
            said.contains(&format!("the lantern of {project}")),
            "{said}"
        );
        assert!(
            said.contains(&format!("the lantern rules {project}")),
            "{said}"
        );
        for alien in ["parent", "lit here", "for all", other, "one person alone"] {
            assert!(!said.contains(alien), "{project} reads {alien}: {said}");
        }
        let said = recalled(&mut s, sid, Some(&turn), list()).unwrap();
        assert!(said.contains(sid.as_str()), "{said}");
        for alien in [parent.as_str(), other_sid.as_str()] {
            assert!(!said.contains(&format!("- {alien} (")), "{said}");
        }
        for alien in [&of_parent, other_turn] {
            let ask = HistoryAsk {
                turn: Some(alien.0.clone()),
                ..list()
            };
            let why = recalled(&mut s, sid, Some(&turn), ask).unwrap_err();
            assert!(why.contains("has no turn"), "{why}");
        }
        for alien in [&parent, other_sid] {
            let ask = HistoryAsk {
                session: Some(alien.0.clone()),
                ..list()
            };
            let why = recalled(&mut s, sid, Some(&turn), ask).unwrap_err();
            assert!(why.contains("has no session"), "{why}");
        }
        s.complete(sid, &turn, "so it was");
    }
    // Nor the parent theirs, also where a stand-in of a request is kept in it
    // for an earlier release.
    let t = s.t();
    s.core.close_projects(t, "a test").unwrap();
    let t = s.t();
    s.core.leave_for_earlier(t).unwrap();
    s.drain();
    let db = rusqlite::Connection::open(dir.path().join("core.sqlite")).unwrap();
    let count = "SELECT count(*) FROM docs WHERE kind = 'original' AND id LIKE '%!stands'";
    let stand_ins: u32 = db.query_row(count, [], |r| r.get(0)).unwrap();
    assert!(
        stand_ins > 0,
        "nothing stands for them: this proves nothing"
    );
    let said = recalled(&mut s, &parent, None, about("lantern")).unwrap();
    assert!(said.contains("the lantern for all"), "{said}");
    assert!(said.contains("2 more here are for one person"), "{said}");
    for alien in ["of alpha", "of beta", "rules"] {
        assert!(!said.contains(alien), "the parent reads {alien}: {said}");
    }
}

/// The harness lost the history of a project's conversation; the core did
/// not, and the session that begins again is told how to read it.
#[test]
fn what_a_lost_session_was_asked_is_read_by_the_next() {
    let (mut s, _) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "the anchor of alpha");
    let alpha = up(&mut s, "alpha");
    s.serve(&alpha, "the anchor holds");
    s.exit(&alpha);
    s.describe(&alpha);
    assert!(s.take_open(&alpha));
    s.event(
        &alpha,
        AdapterEvent::OpenFailed {
            holder: None,
            reason: "no such session".into(),
            ended: true,
            account: false,
            gone: true,
            waits: false,
        },
    );
    ask(&mut s, 2, Some("alpha"), "and before?");
    let second = up(&mut s, "alpha");
    assert_ne!(second, alpha);
    let seed = s.seeds.iter().rev().find(|(of, _)| of == &second);
    let seed = seed.and_then(|(_, seed)| seed.clone()).unwrap();
    assert!(seed.contains("read with the `history` tool"), "{seed}");
    let (turn, ..) = begin(&mut s, &second);
    let said = recalled(&mut s, &second, Some(&turn), about("anchor")).unwrap();
    assert!(
        said.contains("the anchor of alpha") && said.contains("the anchor holds"),
        "{said}"
    );
}

/// Who may see what is the same there: what one person alone may see is not
/// read in a turn that answers somebody else.
#[test]
fn what_is_private_in_a_project_is_not_read_for_another() {
    let (mut s, _) = arbiter(3);
    let private = daimon_core::engine::Incoming {
        audience: Audience::Human {
            id: HumanId::new("100"),
        },
        ..request(1, "the secret cove")
    };
    let t = s.t();
    let alpha = Some("alpha".into());
    s.core.receive_about(t, private, alpha).unwrap();
    s.drain();
    let sid = up(&mut s, "alpha");
    s.serve(&sid, "the cove it is");
    ask(&mut s, 2, Some("alpha"), "and the cove?");
    let (turn, ..) = begin(&mut s, &sid);
    let read = recalled(&mut s, &sid, Some(&turn), about("cove")).unwrap_or_else(|why| why);
    assert!(read.contains("for one person"), "{read}");
    assert!(
        !read.contains("secret") && !read.contains("it is"),
        "{read}"
    );
}

const MINUTE: u64 = 60_000;

/// A parent and the conversation of a project, both in a turn, with another
/// release wanted.
fn overlapping() -> (Sim, Arc<Link>, [(SessionId, TurnId); 2]) {
    let link = Arc::new(Link::default());
    let config = CoreConfig {
        successor: Some(link.clone()),
        turn_deadline_ms: 600 * MINUTE,
        turn_max_ms: 600 * MINUTE,
        ..with(3)
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let parent = s.conversation("s", "x");
    s.boot(&parent);
    ask(&mut s, 1, Some("beta"), "work 1");
    let child = up(&mut s, "beta");
    let (theirs, ..) = begin(&mut s, &child);
    s.say("s", "words 1");
    let (own, ..) = begin(&mut s, &parent);
    link.0.store(true, std::sync::atomic::Ordering::Relaxed);
    s.advance(10);
    (s, link, [(parent, own), (child, theirs)])
}

/// All of the family said that nothing runs, where they were asked.
fn all_rest(s: &mut Sim, all: &[&SessionId]) {
    for sid in all {
        if s.take_request(sid, |r| matches!(r, Request::Rest))
            .is_some()
        {
            s.event(sid, AdapterEvent::Rests { runs: None });
        }
    }
}

/// Turns that overlap without end cross all the same, in a bounded time: none
/// is cut and nothing is lost.
#[test]
fn turns_that_overlap_without_end_get_a_moment_of_rest() {
    let (mut s, _, [(parent, mut own), (child, mut theirs)]) = overlapping();
    let mut n = 1;
    let left = loop {
        assert!(n < 20, "it never crosses: {:?}", s.core.crossing_waits());
        n += 1;
        // Each has one more waiting when its turn ends in the other's.
        s.complete(&child, &theirs, "done");
        ask(&mut s, n, Some("beta"), &format!("work {n}"));
        s.advance(MINUTE);
        if waits(&s, &child) {
            // Its message waited, and the other's turn ended by itself.
            s.complete(&parent, &own, "said");
            all_rest(&mut s, &[&parent, &child]);
            break format!("work {n}");
        }
        theirs = begin(&mut s, &child).0;
        s.advance(MINUTE);
        s.complete(&parent, &own, "said");
        s.say("s", &format!("words {n}"));
        if waits(&s, &parent) {
            s.complete(&child, &theirs, "done");
            all_rest(&mut s, &[&parent, &child]);
            break format!("words {n}");
        }
        own = begin(&mut s, &parent).0;
    };
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
    assert!(n >= 4, "a message was held at once: {left}");
    let all = s.obs().originals;
    let of = all.iter().find(|o| o.text == left).unwrap();
    assert!(
        of.phase == Phase::Queued && of.attempts.is_empty(),
        "{of:?}"
    );
}

/// The queue goes on in what serves next, each once.
#[test]
fn what_waited_for_the_rest_is_answered_once_after_it() {
    let (mut s, link, [(parent, own), (child, theirs)]) = overlapping();
    s.advance(11 * MINUTE);
    s.complete(&child, &theirs, "done");
    ask(&mut s, 2, Some("beta"), "work 2");
    s.advance(10);
    assert!(waits(&s, &child), "a new turn began while another runs");
    // A person's words go to the turn that runs, or wait.
    s.complete(&parent, &own, "said");
    s.say("s", "words 2");
    all_rest(&mut s, &[&parent, &child]);
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
    // The one that serves next wants no other.
    link.0.store(false, std::sync::atomic::Ordering::Relaxed);
    s.advance(10);
    s.serve(&child, "two");
    s.serve(&parent, "and two");
    s.advance(10);
    assert!(
        waits(&s, &child) && waits(&s, &parent),
        "one was given twice"
    );
}

/// What a person was told of the change of release.
fn told(s: &Sim) -> Vec<String> {
    let all = s.obs().deliveries.into_iter().map(|d| d.text);
    all.filter(|t| t.contains("another release")).collect()
}

/// A turn that never ends holds nobody without end: the person is told at the
/// start of the wait, all goes on after it, and nobody waits for that turn
/// again.
#[test]
fn a_turn_that_does_not_end_is_waited_for_once() {
    let (mut s, _, [(parent, own), (child, theirs)]) = overlapping();
    s.complete(&parent, &own, "said");
    s.advance(10 * MINUTE);
    assert!(told(&s).is_empty());
    s.say("s", "are you there?");
    let said = told(&s);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("waits 10 minutes at most"), "{said:?}");
    assert!(
        said[0].contains("project beta: the turn that runs now") && !said[0].contains('\n'),
        "{said:?}"
    );
    s.say("s", "hello?");
    s.advance(9 * MINUTE);
    assert!(waits(&s, &parent), "it began a turn");
    s.advance(MINUTE);
    assert!(
        !s.sent
            .iter()
            .any(|(_, r)| matches!(r, Request::Interrupt { .. })),
        "a turn was cut"
    );
    s.serve(&parent, "here");
    for n in 0..100 {
        s.say("s", &format!("and now {n}?"));
        s.serve(&parent, "still here");
        s.advance(5 * MINUTE);
    }
    assert_eq!(told(&s).len(), 1);
    // It ends at last, and all cross with no more ado.
    s.complete(&child, &theirs, "done");
    s.advance(10);
    all_rest(&mut s, &[&parent, &child]);
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
}

/// Long turns one after the other: each time it is tried again later.
#[test]
fn between_one_wait_and_the_next_the_pause_grows() {
    let (mut s, _, [(parent, own), (child, mut theirs)]) = overlapping();
    s.complete(&parent, &own, "said");
    let mut waited = Vec::new();
    for minute in 0..12 * 60 {
        // What had waited is served first: said in its turn, it would steer it.
        while !waits(&s, &parent) {
            s.serve(&parent, "here");
        }
        s.say("s", &format!("minute {minute}"));
        if waits(&s, &parent) {
            waited.push(minute);
        } else {
            s.serve(&parent, "here");
        }
        if minute % 25 == 24 {
            // Another begins at once, while the parent has one.
            s.say("s", "more");
            let more = (!waits(&s, &parent)).then(|| begin(&mut s, &parent).0);
            if more.is_some() {
                s.complete(&child, &theirs, "done");
                ask(&mut s, 1000 + minute, Some("beta"), "go on");
                s.advance(10);
                theirs = begin(&mut s, &child).0;
            }
            if let Some(turn) = more {
                s.complete(&parent, &turn, "said");
            }
        }
        s.advance(MINUTE);
        assert!(!s.core.leaves());
    }
    let begins: Vec<u32> = (waited.iter().copied())
        .filter(|m| !waited.contains(&(m.wrapping_sub(1))))
        .collect();
    assert!((3..=6).contains(&begins.len()), "{begins:?}");
    assert!(waited.len() <= 10 * begins.len(), "{waited:?}");
    let gaps: Vec<u32> = begins.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(gaps.windows(2).all(|g| g[0] < g[1]), "{gaps:?}");
}

/// A turn that asked something of another conversation of the family may wait
/// for its answer: that one begins, whatever is held.
#[test]
fn who_a_running_turn_asked_is_not_held() {
    let (mut s, _, [(parent, own), (child, theirs)]) = overlapping();
    s.complete(&child, &theirs, "done");
    s.advance(12 * MINUTE);
    let op = ControllerOp::Consult {
        to: c(""),
        question: "what of this?".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Shared,
        project: Some("beta".into()),
    };
    words(call(&mut s, &parent, Some(&own), op)).unwrap();
    s.advance(10);
    s.serve(&child, "this");
    ask(&mut s, 3, Some("beta"), "another's");
    s.advance(10);
    assert!(waits(&s, &child), "one that nobody waits for here began");
    s.complete(&parent, &own, "said");
}

/// Work in the background is no turn that ends soon: no message waits for it.
#[test]
fn work_in_the_background_holds_no_message() {
    let (mut s, _, [(parent, own), (child, theirs)]) = overlapping();
    s.complete(&parent, &own, "said");
    s.advance(11 * MINUTE);
    s.say("s", "and you?");
    assert!(waits(&s, &parent));
    s.complete(&child, &theirs, "done");
    s.advance(10);
    all_rest(&mut s, &[&parent]);
    rests(&mut s, &child, Some("a terminal"));
    s.serve(&parent, "here");
}

/// Not in a day either: whoever writes is served each time, and what runs in
/// the project's conversation is not ended, holds the crossing and is named.
#[test]
fn work_in_the_background_for_more_than_a_day_leaves_nobody_waiting() {
    let (mut s, _, [(parent, own), (child, theirs)]) = overlapping();
    let runs = |tasks: Vec<String>| AdapterEvent::Background {
        reading: Vec::new(),
        tasks,
        ids: Vec::new(),
        ended: Vec::new(),
        told: Vec::new(),
    };
    s.event(&child, runs(vec!["a long training".into()]));
    s.complete(&child, &theirs, "it runs");
    s.complete(&parent, &own, "said");
    for n in 0..30 * 4 {
        s.say("s", &format!("and now {n}?"));
        assert!(!waits(&s, &parent), "message {n} waits");
        s.serve(&parent, "here");
        s.advance(15 * MINUTE);
        // What it is reminded of is served there too.
        while !waits(&s, &child) {
            s.serve(&child, "it still runs");
        }
        assert!(!s.core.leaves() && s.ended.is_empty(), "it was cut");
        let named = s.core.crossing_waits().unwrap_or_default();
        assert!(named.contains("a long training"), "{named}");
    }
    assert!(told(&s).is_empty());
    s.event(&child, runs(Vec::new()));
    s.advance(11 * MINUTE);
    while !waits(&s, &child) {
        s.serve(&child, "it ended well");
    }
    all_rest(&mut s, &[&parent, &child]);
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
}

/// Nobody waits for a goal: its next step lets the others end from the first
/// moment, and goes on where they do not.
#[test]
fn a_goal_waits_at_once_and_goes_on_if_the_others_do_not_end() {
    let (mut s, _, [(parent, own), (child, theirs)]) = overlapping();
    let t = s.t();
    s.core
        .set_goal(t, &c("s"), "ship it".into(), human())
        .unwrap();
    s.drain();
    s.complete(&parent, &own, "said");
    s.advance(MINUTE);
    assert!(s.take_core_continuation(&parent).is_none(), "it began");
    // A person is served meanwhile.
    s.say("s", "words 2");
    s.serve(&parent, "here");
    s.advance(20 * MINUTE);
    s.advance(MINUTE);
    assert!(s.take_core_continuation(&parent).is_some(), "it stopped");
    drop((child, theirs));
}

/// The harness of a project that had nothing to do is ended only on its word.
#[test]
fn a_harness_that_runs_something_is_not_ended_at_rest() {
    let (mut s, _) = arbiter(3);
    let rest = s.core.config().project_rest_ms;
    ask(&mut s, 1, Some("beta"), "one");
    let child = up(&mut s, "beta");
    s.serve(&child, "done");
    s.advance(10);
    s.advance(rest);
    for _ in 0..5 {
        rests(&mut s, &child, Some("a terminal"));
        s.advance(10);
        assert!(!s.ended.contains(&child), "its command was cut");
        s.advance(MINUTE);
    }
    // It ends, and so does its harness.
    rests(&mut s, &child, None);
    s.advance(10);
    assert!(s.ended.contains(&child));
}

/// No answer is not rest: what its harness runs would be lost unknown.
#[test]
fn a_harness_whose_adapter_never_answers_is_not_ended() {
    let (mut s, _) = arbiter(3);
    let rest = s.core.config().project_rest_ms;
    ask(&mut s, 1, Some("beta"), "one");
    let child = up(&mut s, "beta");
    s.serve(&child, "done");
    s.advance(10);
    s.advance(rest);
    for _ in 0..30 {
        s.advance(MINUTE);
        assert!(!s.ended.contains(&child));
    }
    rests(&mut s, &child, None);
    s.advance(10);
    assert!(s.ended.contains(&child));
}

/// A subagent in the background, by the list of its adapter.
fn works(tasks: &[&str]) -> AdapterEvent {
    AdapterEvent::Background {
        reading: Vec::new(),
        tasks: tasks.iter().map(|t| (*t).into()).collect(),
        ids: Vec::new(),
        ended: Vec::new(),
        told: Vec::new(),
    }
}

/// Another session for a project cuts nothing that its harness still runs: a subagent of its list, something only
/// its adapter's word tells, or what no word came of. It goes on meanwhile,
/// and says what it waits for.
#[test]
fn a_new_session_of_a_project_waits_for_what_its_harness_runs() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    s.event(&alpha, works(&["subagent 7"]));
    s.complete(&alpha, &turn, "it works on it");
    let op = ControllerOp::Project {
        renew: Some("alpha".into()),
    };
    words(call(&mut s, &main, None, op)).unwrap();
    s.advance(26 * 60 * MINUTE);
    assert!(!s.ended.contains(&alpha), "its subagent was cut");
    let said = index(&mut s, &main);
    assert!(
        said.contains("new session waits") && said.contains("subagent 7"),
        "{said}"
    );
    // It serves meanwhile.
    ask(&mut s, 2, Some("alpha"), "two");
    s.serve(&alpha, "two done");
    // Its list is empty: what it says of the rest counts.
    s.sent.retain(|(_, r)| !matches!(r, Request::Rest));
    s.event(&alpha, works(&[]));
    for _ in 0..11 {
        s.advance(MINUTE);
        while !waits(&s, &alpha) {
            s.serve(&alpha, "what it brought is read");
        }
    }
    rests(&mut s, &alpha, Some("a terminal"));
    assert!(!s.ended.contains(&alpha), "its terminal was cut");
    let said = index(&mut s, &main);
    assert!(said.contains("a terminal"), "{said}");
    ask(&mut s, 3, Some("alpha"), "three");
    s.serve(&alpha, "three done");
    // No answer: it goes on, and what is asked waits only as long as one may take.
    s.sent.retain(|(_, r)| !matches!(r, Request::Rest));
    s.advance(MINUTE);
    ask(&mut s, 4, Some("alpha"), "four");
    s.advance(21_000);
    s.serve(&alpha, "four done");
    assert!(!s.ended.contains(&alpha), "it was ended on no word");
    s.advance(30 * MINUTE);
    let why = view(&s, "alpha").change_waits.unwrap();
    assert!(
        why.contains("does not say") && why.contains("minutes so far"),
        "{why}"
    );
    s.sent.retain(|(_, r)| !matches!(r, Request::Rest));
    // What it is reminded of is served, and it is asked again between two.
    for _ in 0..5 {
        s.advance(MINUTE);
        while !waits(&s, &alpha) {
            s.serve(&alpha, "still at it");
        }
    }
    rests(&mut s, &alpha, None);
    assert!(s.ended.contains(&alpha));
    s.exit(&alpha);
    assert_ne!(view(&s, "alpha").session.unwrap(), alpha);
}

/// The same where its parent goes to another harness: the project follows it
/// once its own runs nothing.
#[test]
fn a_project_follows_its_parents_harness_once_its_own_runs_nothing() {
    let (mut s, main) = arbiter(3);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, _, _) = begin(&mut s, &alpha);
    s.event(&alpha, works(&["subagent 7"]));
    s.complete(&alpha, &turn, "it works on it");
    s.exit(&main);
    let t = s.t();
    let z = HarnessName::new("z");
    s.core
        .select_harness(t, &c("s"), z, Some(human()), None)
        .unwrap();
    s.drain();
    for _ in 0..30 {
        s.advance(MINUTE);
        while !waits(&s, &alpha) {
            s.serve(&alpha, "it still runs");
        }
    }
    assert!(!s.ended.contains(&alpha), "its subagent was cut");
    let waits = view(&s, "alpha").change_waits.unwrap();
    assert!(waits.contains("subagent 7"), "{waits}");
}

// ---- the way back to a release from before projects ------------------------

/// The conversation `s`, up, with its store there and another release that is
/// wanted later.
fn with_link(path: &Path) -> (Sim, SessionId, Arc<Link>) {
    let link = Arc::new(Link::default());
    let config = CoreConfig {
        successor: Some(link.clone()),
        ..with(3)
    };
    let mut s = Sim::with(config, Store::open(path).unwrap(), caps());
    let main = s.conversation("s", "x");
    s.boot(&main);
    (s, main, link)
}

/// `current` names a release that says this of projects (see [`Link`]), or
/// this one again.
fn goes(s: &mut Sim, link: &Link, says: Option<u8>) {
    let order = std::sync::atomic::Ordering::Relaxed;
    link.1.store(says.unwrap_or_default(), order);
    link.0.store(says.is_some(), order);
    s.advance(10);
}

/// The requests that an earlier release reads: where, which, how each stands.
fn read_before(path: &Path) -> Vec<(String, String, String)> {
    let db = rusqlite::Connection::open(path).unwrap();
    let sql = "SELECT body FROM docs WHERE kind='original' AND body LIKE '%instruction:%' ORDER BY json_extract(body, '$.dedup')";
    let mut read = db.prepare(sql).unwrap();
    let bodies = read.query_map([], |r| r.get::<_, String>(0)).unwrap();
    let of = |v: &serde_json::Value| v.as_str().unwrap().to_string();
    bodies
        .map(|b| serde_json::from_str::<serde_json::Value>(&b.unwrap()).unwrap())
        .map(|v| {
            let phase = of(&v["phase"]["phase"]);
            (of(&v["conversation"]), of(&v["dedup"]), phase)
        })
        .collect()
}

/// What whoever opens an earlier release does first, with this one down.
fn leaves_for_earlier(path: &Path, now: u64) {
    let mut s = again(path, now);
    let t = s.t();
    s.core.leave_for_earlier(t).unwrap();
}

fn in_main(n: u32, phase: &str) -> (String, String, String) {
    ("s".into(), format!("instruction:{n}"), phase.into())
}

/// Open work of a project is not rest: it goes on here, named, however long it
/// takes, and nobody waits for it. Once it ends the conversation crosses,
/// before the next request, which nobody began and which stays of its project.
#[test]
fn the_way_back_waits_for_a_project_and_takes_no_other_request() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let (mut s, main, link) = with_link(&path);
    ask(&mut s, 1, Some("alpha"), "one long matter");
    let alpha = up(&mut s, "alpha");
    let (turn, ..) = begin(&mut s, &alpha);
    goes(&mut s, &link, Some(2));
    // Its turn ends and it is not finished: it waits for a build.
    let on = report(ReportState::Progress, "it waits for a build");
    call(&mut s, &alpha, Some(&turn), on);
    s.complete(&alpha, &turn, "so far");
    for _ in 0..3 {
        all_rest(&mut s, &[&main, &alpha]);
        s.advance(10_000);
    }
    assert!(!s.core.leaves(), "it left open work behind");
    let why = s.core.crossing_waits().unwrap();
    assert!(
        why.contains("project alpha: commission r1") && why.contains("before projects"),
        "{why}"
    );
    s.say("s", "and you?");
    s.serve(&main, "here");
    assert!(read_before(&path).is_empty());
    // Its next turn ends it.
    s.advance(400_000);
    let (turn, ..) = begin(&mut s, &alpha);
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "ruled");
    let two = ask(&mut s, 2, Some("alpha"), "the next one");
    all_rest(&mut s, &[&main, &alpha]);
    s.advance(10);
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
    assert!(waits(&s, &alpha) && waits(&s, &main), "it was begun");
    assert!(read_before(&path).is_empty() && s.core.projects_begun().is_empty());
    // This release is wanted again before it left.
    goes(&mut s, &link, None);
    assert!(waits(&s, &main), "the parent took a project's request");
    assert_eq!(ask(&mut s, 2, Some("alpha"), "the next one"), two);
    let (turn, inputs, project) = begin(&mut s, &alpha);
    assert_eq!((inputs.len(), project.unwrap().id.as_str()), (1, "alpha"));
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "done");
    assert_eq!(s.outcome_of(&two), "settled");
}

/// A conversation, which works for beta or for none, is wanted by an earlier
/// release and has two requests of alpha that nobody began. Nobody was asked
/// yet whether its harness rests.
fn two_wait(
    works: bool,
) -> (
    tempfile::TempDir,
    Sim,
    [SessionId; 2],
    Arc<Link>,
    [OriginalId; 2],
) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let (mut s, first, link) = with_link(&path);
    s.say("s", "words of before");
    s.serve(&first, "said before");
    let main = if works {
        moved(&mut s, &first, "beta").0
    } else {
        first
    };
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, ..) = begin(&mut s, &alpha);
    goes(&mut s, &link, Some(2));
    let waiting = [2, 3].map(|n| ask(&mut s, n, Some("alpha"), &format!("work {n}")));
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "ruled");
    (dir, s, [main, alpha], link, waiting)
}

/// The turn that takes these requests is of alpha, each is given once, and the
/// parent, which works for beta, gets none.
fn only_alpha_takes(
    s: &mut Sim,
    main: &SessionId,
    alpha: &SessionId,
    requests: &[(u32, &OriginalId)],
) {
    let mut given = Vec::new();
    while given.len() < requests.len() {
        let (turn, inputs, project) = begin(s, alpha);
        let project = project.expect("the context of a project");
        assert_eq!(
            (project.id.as_str(), project.revision.as_deref()),
            ("alpha", Some("alpha-0"))
        );
        given.extend(inputs.iter().map(|i| i.text.clone()));
        call(s, alpha, Some(&turn), report(ReportState::Done, ""));
        s.complete(alpha, &turn, "ruled");
        s.advance(10);
    }
    assert!(waits(s, main), "the parent took a project's request");
    assert!(waits(s, alpha), "it was given again");
    for (n, id) in requests {
        let text = format!("work {n}");
        assert_eq!(
            given.iter().filter(|t| t.contains(&text)).count(),
            1,
            "{given:?}"
        );
        assert_eq!(
            &ask(s, *n, Some("alpha"), &text),
            *id,
            "it is known by its key"
        );
        assert_eq!(s.outcome_of(id), "settled");
    }
}

/// The way back is cancelled, or something to wait for comes, at whatever point
/// of the pass that would have it leave: each request is still of its project.
#[test]
fn a_way_back_that_changes_in_any_moment_leaves_each_request_to_its_project() {
    let order = std::sync::atomic::Ordering::Relaxed;
    for (which, works) in [(0, false), (0, true), (1, false), (1, true)] {
        let mut at = 1;
        loop {
            let (_dir, mut s, [main, alpha], link, [two, three]) = two_wait(works);
            rests(&mut s, &main, None);
            assert!(!s.core.leaves() && waits(&s, &main) && waits(&s, &alpha));
            link.2[which].store(at, order);
            rests(&mut s, &alpha, None);
            let came = link.2[which].load(order) == 1;
            if came {
                assert!(waits(&s, &main), "{which} at {at}: the parent took it");
            }
            link.2[which].store(0, order);
            goes(&mut s, &link, None);
            only_alpha_takes(&mut s, &main, &alpha, &[(2, &two), (3, &three)]);
            if !came {
                break;
            }
            at += 1;
        }
        assert!(at > 3, "{which}: it is asked {at} times only");
    }
}

/// The same with a stop in between. The earlier release that served meanwhile
/// writes a request again without what it does not know, and began another one:
/// that one is not done again. Until this one says that it serves again, it
/// dispatches nothing of what was left there.
#[test]
fn a_store_that_served_an_earlier_release_returns_only_what_nobody_began() {
    for took in [false, true] {
        let (dir, mut s, [main, alpha], _, [two, three]) = two_wait(true);
        all_rest(&mut s, &[&main, &alpha]);
        s.advance(10);
        assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
        let now = s.now;
        drop(s);
        let path = dir.path().join("core.sqlite");
        assert_eq!(read_before(&path), []);
        let there = [
            in_main(1, "answered"),
            in_main(2, "queued"),
            in_main(3, "queued"),
        ];
        // Twice is as once.
        for _ in 0..2 {
            leaves_for_earlier(&path, now);
            assert_eq!(read_before(&path), there);
        }
        if took {
            let db = rusqlite::Connection::open(&path).unwrap();
            let write = |id: &OriginalId, change: &str| {
                let sql =
                    format!("UPDATE docs SET body = {change} WHERE kind = 'original' AND id = ?1");
                assert_eq!(db.execute(&sql, [&id.0]).unwrap(), 1);
            };
            write(&two, "json_remove(body, '$.project')");
            write(
                &three,
                "json_set(json_remove(body, '$.project'), '$.phase', json('{\"phase\": \"answered\"}'), '$.obligation', json('null'))",
            );
        }
        let link = Arc::new(Link::default());
        let config = CoreConfig {
            successor: Some(link),
            ..with(3)
        };
        let mut s = Sim::with(config, Store::open(&path).unwrap(), caps());
        s.now = now;
        s.boot(&main);
        s.advance(24 * 60 * MINUTE);
        assert!(s.sent.is_empty(), "{:?}", s.sent);
        let t = s.t();
        s.core.serves_again(t).unwrap();
        s.drain();
        let main = s.obs().conversations[0].session.clone().unwrap();
        s.boot(&main);
        let alpha = up(&mut s, "alpha");
        s.advance(10);
        if took {
            only_alpha_takes(&mut s, &main, &alpha, &[(2, &two)]);
            assert_eq!(ask(&mut s, 3, Some("alpha"), "work 3"), three);
            assert!(waits(&s, &main) && waits(&s, &alpha), "it was done twice");
        } else {
            only_alpha_takes(&mut s, &main, &alpha, &[(2, &two), (3, &three)]);
        }
    }
}

/// Requests that never cease in two projects do not hold it for ever: the
/// turns that run end, what waits is not begun, and it crosses.
#[test]
fn requests_one_after_another_do_not_hold_the_way_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let (mut s, main, link) = with_link(&path);
    let mut n = 0;
    let mut next = |s: &mut Sim, project: &str| {
        n += 1;
        ask(s, n, Some(project), &format!("work {n}"));
    };
    next(&mut s, "alpha");
    next(&mut s, "beta");
    let all = ["alpha", "beta"].map(|p| (p, up(&mut s, p)));
    let begun = |s: &mut Sim, sid: &SessionId| (!waits(s, sid)).then(|| begin(s, sid).0);
    let mut runs: Vec<_> = all.iter().map(|(_, sid)| begun(&mut s, sid)).collect();
    goes(&mut s, &link, Some(2));
    let mut minutes = 0;
    while !s.core.leaves() {
        assert!(minutes < 60, "never: {:?}", s.core.crossing_waits());
        for ((project, sid), runs) in all.iter().zip(&mut runs) {
            minutes += 1;
            s.advance(MINUTE);
            // One more waits always when its turn ends.
            if let Some(turn) = runs.take() {
                s.complete(sid, &turn, "ruled");
                next(&mut s, project);
            }
            all_rest(&mut s, &[&main, &all[0].1, &all[1].1]);
            s.advance(10);
            *runs = begun(&mut s, sid);
        }
    }
    let now = s.now;
    drop(s);
    leaves_for_earlier(&path, now);
    let there = read_before(&path);
    assert!(there.iter().any(|(_, _, phase)| phase == "queued"));
    assert!(there.iter().all(|(at, _, _)| at == "s"), "{there:?}");
}

/// What the other release is for projects is asked only where there are some,
/// and until it is known nothing changes: neither a crossing nor a hold.
#[test]
fn not_knowing_what_the_other_release_serves_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, main, link) = with_link(&dir.path().join("core.sqlite"));
    goes(&mut s, &link, Some(1));
    all_rest(&mut s, &[&main]);
    assert!(s.core.leaves(), "it has nothing of a project");
    goes(&mut s, &link, None);
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, ..) = begin(&mut s, &alpha);
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "ruled");
    goes(&mut s, &link, Some(1));
    for _ in 0..3 {
        all_rest(&mut s, &[&main, &alpha]);
        s.advance(10_000);
    }
    assert!(!s.core.leaves());
    let why = s.core.crossing_waits().unwrap();
    assert!(why.contains("not known yet"), "{why}");
    s.say("s", "and you?");
    s.serve(&main, "here");
    ask(&mut s, 2, Some("alpha"), "two");
    let (turn, ..) = begin(&mut s, &alpha);
    call(&mut s, &alpha, Some(&turn), report(ReportState::Done, ""));
    s.complete(&alpha, &turn, "ruled");
    // One that serves them takes all of it as it is.
    goes(&mut s, &link, Some(0));
    all_rest(&mut s, &[&main, &alpha]);
    s.advance(10);
    all_rest(&mut s, &[&main, &alpha]);
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
}

/// A commission of a project that is open crosses to a release that serves
/// projects, as it is.
#[test]
fn a_release_that_serves_projects_takes_their_open_work() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, main, link) = with_link(&dir.path().join("core.sqlite"));
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, ..) = begin(&mut s, &alpha);
    let on = report(ReportState::Blocked, "it waits for a person");
    call(&mut s, &alpha, Some(&turn), on);
    s.complete(&alpha, &turn, "so far");
    goes(&mut s, &link, Some(0));
    all_rest(&mut s, &[&main, &alpha]);
    s.advance(10);
    all_rest(&mut s, &[&main, &alpha]);
    assert!(s.core.leaves(), "{:?}", s.core.crossing_waits());
}

/// A person closes what does not end, in the store, with the entry down in the
/// middle of a turn: whoever asked reads why, nothing of it is done again, the
/// earlier release has all of it settled, and this one, back, begins nothing.
#[test]
fn a_person_closes_the_work_of_projects_with_the_entry_down() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let (mut s, main, _link) = with_link(&path);
    s.say("s", "ask beta");
    let (turn, ..) = begin(&mut s, &main);
    let asks = consult("", "is it right?", Some("beta"));
    words(call(&mut s, &main, Some(&turn), asks)).unwrap();
    s.complete(&main, &turn, "asked");
    let beta = up(&mut s, "beta");
    begin(&mut s, &beta);
    let one = ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, ..) = begin(&mut s, &alpha);
    let worker = ControllerOp::Worker {
        label: "a build".into(),
        on: daimon_core::contract::WaitCondition::File {
            path: "/nowhere".into(),
        },
        check_ms: None,
        every_ms: None,
    };
    call(&mut s, &alpha, Some(&turn), worker);
    let now = s.now;
    drop(s);
    let mut s = Sim::with(with(3), Store::open(&path).unwrap(), caps());
    s.now = now;
    assert_eq!(s.core.project_work(&c("s")).len(), 2);
    let t = s.t();
    let open = s.core.leave_for_earlier(t).unwrap_err();
    assert!(open.to_string().contains("is not closed"), "{open}");
    let t = s.t();
    let closed = s.core.close_projects(t, "the new release is down").unwrap();
    assert_eq!(closed.len(), 2, "{closed:?}");
    assert!(s.core.project_work(&c("s")).is_empty());
    let obs = s.obs();
    let of = obs.originals.iter().find(|o| o.id == one).unwrap();
    assert_eq!(of.outcome, "interrupted");
    let last = of.commission.as_ref().unwrap().reports.last().unwrap();
    assert!(
        last.state == ReportState::Declined && last.text.contains("the new release is down"),
        "{last:?}"
    );
    // The main conversation asked beta itself: it has the answer to read.
    let back = |o: &&daimon_core::observe::OriginalView| {
        o.conversation == c("s") && o.text.contains("the new release is down")
    };
    assert_eq!(obs.originals.iter().filter(back).count(), 1);
    // Again: nothing is left to close.
    let t = s.t();
    assert!(s.core.close_projects(t, "again").unwrap().is_empty());
    let now = s.now;
    drop(s);
    leaves_for_earlier(&path, now);
    assert_eq!(
        read_before(&path),
        [in_main(1, "interrupted")].map(|mut r| {
            r.2 = "answered".into();
            r
        })
    );
    let mut s = again(&path, now);
    let t = s.t();
    s.core.serves_again(t).unwrap();
    s.drain();
    s.advance(24 * 60 * MINUTE);
    let kept = [&alpha, &beta];
    assert!(s.started.iter().all(|(sid, _)| !kept.contains(&sid)));
    assert!(read_before(&path).is_empty());
}

/// The person pauses everything here, for so long.
fn pause(s: &mut Sim, ms: u64) -> Timestamp {
    let at = s.t();
    s.pause("s", Order::core(at, u64::MAX), at.plus(ms));
    at.plus(ms)
}

/// The turn was asked to end, and its end is seen.
fn cut(s: &mut Sim, sid: &SessionId, turn: &TurnId) {
    let asked = |r: &Request| matches!(r, Request::Interrupt { turn: t } if t == turn);
    assert!(s.take_request(sid, asked).is_some(), "{sid} was not asked");
    let result = TurnResult::Interrupted {
        cause: InterruptCause::Requested,
        parts: Vec::new(),
    };
    s.outcome(sid, turn, result);
}

/// The parent and two projects, the first in a turn with the parent, the
/// second at rest.
fn paused_family(store: Store) -> (Sim, [(SessionId, TurnId); 2], SessionId) {
    let mut s = Sim::with(with(3), store, caps());
    let main = s.conversation("s", "x");
    ask(&mut s, 1, Some("alpha"), "one");
    ask(&mut s, 2, Some("beta"), "two");
    let (alpha, beta) = (up(&mut s, "alpha"), up(&mut s, "beta"));
    let (theirs, ..) = begin(&mut s, &alpha);
    s.serve(&beta, "done");
    s.say("s", "build it");
    let (own, _) = s.start(&main);
    (s, [(main, own), (alpha, theirs)], beta)
}

/// The pause of everything is of the projects too: their turns are cut, one
/// notice says it, what the person writes lets go only the conversation it is
/// for, and at the end each goes on with its own, once.
#[test]
fn a_pause_holds_the_projects_with_it() {
    let (mut s, [(main, own), (alpha, theirs)], beta) = paused_family(Store::memory().unwrap());
    let end = pause(&mut s, 15 * MINUTE);
    cut(&mut s, &main, &own);
    let Some(Paused::Stopping(why)) = s.core.pause_state(&c("s")) else {
        panic!("{:?}", s.core.pause_state(&c("s")));
    };
    assert!(why.starts_with("project alpha: "), "{why}");
    cut(&mut s, &alpha, &theirs);
    let stopped = |s: &Sim| matches!(s.core.pause_state(&c("s")), Some(Paused::Stopped { .. }));
    assert!(stopped(&s), "{:?}", s.core.pause_state(&c("s")));
    let told = posts(&s, DeliveryKind::Notice);
    let told = told
        .iter()
        .filter(|t| t.starts_with("Paused with the rest"));
    assert_eq!(told.count(), 1);
    // Nothing begins in any, a first conversation of a project neither.
    ask(&mut s, 3, Some("beta"), "three");
    ask(&mut s, 4, Some("gamma"), "four");
    s.advance(MINUTE);
    assert!(waits(&s, &beta) && waits(&s, &alpha) && waits(&s, &main));
    // The person's words are answered here, and only here.
    s.say("s", "what were you doing?");
    let (turn, inputs) = s.start(&main);
    assert_eq!(inputs[0].text, "what were you doing?");
    // The harness of the projects has no way to say it: that is not nothing.
    let not_said = "not known whether its harness runs something by itself";
    let background = ["alpha", "beta"].map(|p| format!("project {p}: {not_said}"));
    assert_eq!(s.core.pause_state(&c("s")), Some(answering(&background)));
    s.complete(&main, &turn, "building");
    s.advance(MINUTE);
    assert!(waits(&s, &beta) && waits(&s, &alpha) && waits(&s, &main));
    s.advance(end.0 - s.now + 1);
    assert_eq!(s.core.pause_state(&c("s")), None);
    for (sid, was) in [(&main, "build it"), (&alpha, "one")] {
        let (turn, inputs) = s.start(sid);
        let text = &inputs[0].text;
        assert!(
            text.contains(was) && text.contains("paused everything"),
            "{text}"
        );
        s.complete(sid, &turn, "built");
    }
    s.serve(&beta, "and three");
    let gamma = up(&mut s, "gamma");
    s.serve(&gamma, "and four");
    s.advance(MINUTE);
    for sid in [&main, &alpha, &beta, &gamma] {
        assert!(waits(&s, sid), "once");
    }
}

fn answering<T: ToString>(background: &[T]) -> Paused {
    let background = background.iter().map(ToString::to_string).collect();
    Paused::Answering { background }
}

/// What a project's harness left running is named all the time that the pause
/// lasts, also while the main conversation answers the person, who is told of
/// both, each once; and nobody is let go to say it.
#[test]
fn what_a_project_left_running_is_named_beside_an_answer() {
    let family = || {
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
        let tasks = |what: &str| AdapterEvent::Background {
            tasks: vec![what.into()],
            ids: Vec::new(),
            ended: Vec::new(),
            told: Vec::new(),
            reading: Vec::new(),
        };
        s.event(&alpha, tasks("make"));
        pause(&mut s, 15 * MINUTE);
        (s, main, alpha, tasks)
    };
    let rests = |s: &mut Sim, sid: &SessionId, background: &[&str]| {
        let event = AdapterEvent::Halted {
            order: s.halts.get(sid).copied().expect("it was asked to stop"),
            runs: None,
            background: background.iter().map(ToString::to_string).collect(),
        };
        s.event(sid, event);
    };
    let state = |s: &Sim| s.core.pause_state(&c("s"));
    let left = "project alpha: make";
    let stopped = Some(Paused::Stopped {
        background: vec![left.into()],
        mute: false,
    });

    let (mut s, main, alpha, tasks) = family();
    rests(&mut s, &main, &[]);
    rests(&mut s, &alpha, &["make"]);
    assert_eq!(state(&s), stopped);
    s.say("s", "and this?");
    let (turn, _) = s.start(&main);
    assert_eq!(state(&s), Some(answering(&[left])));
    // What the answer itself starts, beside it.
    s.event(&main, tasks("review the docs"));
    assert_eq!(state(&s), Some(answering(&["review the docs", left])));
    s.complete(&main, &turn, "this");
    assert_eq!(state(&s), Some(answering(&["review the docs", left])));
    let let_go = |r: &Request| matches!(r, Request::Halt { on: false, .. });
    assert!(s.take_request(&alpha, let_go).is_none(), "it was let go");
    let t = s.t();
    s.core.stop(t, &c("s"), &human()).unwrap();
    s.drain();
    rests(&mut s, &main, &[]);
    assert_eq!(state(&s), stopped);

    // The main one answers before the project's has confirmed its end.
    let (mut s, main, alpha, _) = family();
    rests(&mut s, &main, &["serve"]);
    s.say("s", "and this?");
    s.start(&main);
    let Some(Paused::Stopping(why)) = state(&s) else {
        panic!("{:?}", state(&s));
    };
    assert!(why.starts_with("project alpha: "), "{why}");
    rests(&mut s, &alpha, &["make"]);
    assert_eq!(state(&s), Some(answering(&[left])));
}

/// A Resume in the main conversation takes all of them out of the pause; a
/// Stop there ends what the pause had cut in any.
#[test]
fn a_stop_and_a_resume_in_a_pause_are_of_the_projects_too() {
    for stops in [false, true] {
        let (mut s, [(main, own), (alpha, theirs)], _) = paused_family(Store::memory().unwrap());
        pause(&mut s, 15 * MINUTE);
        cut(&mut s, &main, &own);
        cut(&mut s, &alpha, &theirs);
        let t = s.t();
        if stops {
            s.core.stop(t, &c("s"), &human()).unwrap();
        }
        s.core.resume_as(t, &c("s"), human()).unwrap();
        s.drain();
        assert_eq!(s.core.pause_state(&c("s")), Some(Paused::Lifted));
        if stops {
            s.advance(20 * MINUTE);
            assert!(waits(&s, &main) && waits(&s, &alpha), "it was over");
            s.say("s", "and now?");
            ask(&mut s, 3, Some("alpha"), "three");
        }
        s.serve(&main, "done");
        s.serve(&alpha, "done");
    }
}

/// The store of the host knows how long the main conversation stood paused,
/// and no other: a date of a project's own is counted with that.
#[test]
fn a_date_of_a_project_does_not_come_for_a_pause() {
    let mut s = Sim::with(with(3), Store::memory().unwrap(), caps());
    s.conversation("s", "x");
    ask(&mut s, 1, Some("alpha"), "one");
    let alpha = up(&mut s, "alpha");
    let (turn, ..) = begin(&mut s, &alpha);
    let first = report(ReportState::Progress, "half of it");
    words(call(&mut s, &alpha, Some(&turn), first)).unwrap();
    s.complete(&alpha, &turn, "half");
    // Its check is due in a minute.
    let end = pause(&mut s, 15 * MINUTE);
    s.advance(end.0 - s.now + 1);
    s.advance(MINUTE - 5_000);
    assert!(waits(&s, &alpha), "its check came early");
    s.advance(10_000);
    assert!(!waits(&s, &alpha), "it is reminded");
}

/// While everything is paused nothing waits to cross together: no person is
/// told so many minutes for a message that the pause holds, and its time is
/// none of that wait.
#[test]
fn the_wait_to_cross_does_not_run_in_a_pause() {
    let (mut s, _, [(parent, own), _]) = overlapping();
    s.complete(&parent, &own, "said");
    s.advance(10 * MINUTE);
    let before = Timestamp(s.now - 5_000);
    let end = pause(&mut s, 60 * MINUTE);
    // The worker of the other turn never ends, and this was sent before the
    // order.
    let held = s.say_sent("s", "are you there?", before);
    s.advance(2 * MINUTE);
    assert_eq!(s.original(&held).phase, Phase::Queued);
    assert!(told(&s).is_empty(), "{:?}", told(&s));
    s.say("s", "and now?");
    s.serve(&parent, "here");
    s.advance(end.0 - s.now - 10);
    assert!(told(&s).is_empty() && waits(&s, &parent));
    // The wait goes on from where it was: ten minutes are left of it.
    s.advance(20);
    assert_eq!(told(&s).len(), 1);
    s.advance(9 * MINUTE);
    assert!(waits(&s, &parent), "the pause was counted");
    s.advance(2 * MINUTE);
    s.serve(&parent, "I am");
}
