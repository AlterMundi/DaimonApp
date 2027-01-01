//! `g-session-self-goal`: one conversation changes another's goal, on the
//! person's word or by their standing grant to every conversation of theirs,
//! never for somebody else, and never what the person paused or stopped.

mod common;
#[path = "common/place.rs"]
mod place;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, BaseContext, Capabilities, ClientIdentifier, ControllerOp, ControllerRefusal,
    ControllerReply, PairedHuman, Request, SteerAck, TopicGoalChange,
};
use daimon_core::engine::{HumanGoal, Incoming};
use daimon_core::events::EventKind;
use daimon_core::ids::{HumanId, OriginalId, RequestId, SessionId, Timestamp, TurnId};
use daimon_core::model::{
    Audience, Author, ConsultScope, Consultation, DeliveryKind, GoalStatus, InputKind, PersonAsked,
    Phase, Report, ReportState, ReturnAddress, Surface, SurfaceEnvelope, Visibility, WakeClass,
    WordsOf,
};
use daimon_core::provenance::{Born, Provenance};
use daimon_core::{CoreConfig, Store};

const NO_AUTHORITY: ControllerReply = ControllerReply::Refused {
    reason: ControllerRefusal::NoAuthority,
};

fn sim(coordinates: bool) -> Sim {
    let config = CoreConfig {
        outside_consult: true,
        coordinates,
        ..config()
    };
    Sim::with(config, Store::memory().unwrap(), caps())
}

fn set(text: &str) -> TopicGoalChange {
    TopicGoalChange::Set {
        objective: text.into(),
    }
}

fn ask(s: &mut Sim, sid: &SessionId, turn: &TurnId, change: TopicGoalChange) -> ControllerReply {
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op: ControllerOp::TopicGoal {
                to: c("c9"),
                change,
            },
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no controller reply: {other:?}"),
    }
}

fn alpha() -> Author {
    Author::Session {
        id: "100:7".into(),
        name: Some("Alpha".into()),
        request: "direct:1".into(),
        parent: None,
        depth: 0,
        arbiter: false,
        words: None,
    }
}

/// The request `n` of Alpha, as this conversation's entry takes it.
fn take(s: &mut Sim, n: u32, change: &TopicGoalChange) -> OriginalId {
    take_from(s, n, change, alpha(), None)
}

fn take_from(
    s: &mut Sim,
    n: u32,
    change: &TopicGoalChange,
    author: Author,
    person: Option<&PersonAsked>,
) -> OriginalId {
    take_in(s, "c1", n, change, author, person)
}

fn take_in(
    s: &mut Sim,
    conversation: &str,
    n: u32,
    change: &TopicGoalChange,
    author: Author,
    person: Option<&PersonAsked>,
) -> OriginalId {
    let incoming = Incoming {
        conversation: c(conversation),
        author,
        surface: Surface::Internal,
        kind: InputKind::Text,
        text: change.words(),
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: "100:7".into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: Some(format!("instruction:{n}")),
        envelope: None,
        wake: WakeClass::Evidence,
    };
    let t = s.t();
    let o = s.core.take_topic_goal(t, incoming, change, person).unwrap();
    s.drain();
    o
}

fn report(s: &Sim, o: &OriginalId) -> Report {
    let obs = s.obs();
    let o = obs.originals.iter().find(|x| &x.id == o).unwrap();
    assert_eq!(o.phase, Phase::Answered);
    let m = o.commission.as_ref().unwrap();
    assert_eq!(m.reports.len(), 1, "{m:?}");
    m.reports[0].clone()
}

fn person(s: &mut Sim, op: HumanGoal) {
    let t = s.t();
    s.core.human_goal(t, &c("c1"), op, human()).unwrap();
    s.drain();
}

#[test]
fn a_persons_message_lets_a_session_ask() {
    let mut s = sim(false);
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "give c9 its goal");
    let (turn, _) = s.start(&sid);
    let reply = ask(&mut s, &sid, &turn, set("ship it"));
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    let obs = s.obs();
    let [asked] = &obs.consultations[..] else {
        panic!("{:?}", obs.consultations)
    };
    assert_eq!(asked.goal_change, Some(set("ship it")));
    assert!(asked.question.contains("ship it") && asked.original.is_some());
}

/// Every conversation of the person's may, as itself; only the person takes it
/// from one.
#[test]
fn with_no_person_behind_it_a_session_asks_as_itself_unless_restricted() {
    for coordinates in [CoreConfig::default().coordinates, false] {
        let mut s = sim(coordinates);
        let sid = s.conversation("c1", "alpha");
        s.session_request("c1", "put c9 to work");
        let (turn, _) = s.start(&sid);
        let reply = ask(&mut s, &sid, &turn, set("ship it"));
        assert_eq!(reply == NO_AUTHORITY, !coordinates, "{reply:?}");
        let asked = s.obs().consultations;
        assert_eq!(asked.len(), usize::from(coordinates));
        for c in asked {
            assert!(c.original.is_none());
            assert!(!c.effective_author.is_human(), "{:?}", c.effective_author);
        }
    }
}

/// A core whose owner described the paired person, id 100, asking outside.
fn paired(caps: Capabilities) -> (Sim, SessionId) {
    let mut config = config();
    config.outside_consult = true;
    config.adapter.base_context = Some(BaseContext {
        human: Some(Box::new(PairedHuman {
            name: None,
            identifiers: vec![ClientIdentifier {
                client: "telegram".into(),
                id: "100".into(),
            }],
        })),
        ..BaseContext::default()
    });
    let mut s = Sim::with(config, Store::memory().unwrap(), caps);
    let sid = s.conversation("c1", "alpha");
    (s, sid)
}

fn stranger() -> Author {
    Author::Human {
        id: HumanId::new("200"),
    }
}

fn stranger_says(s: &mut Sim) {
    s.say_as(
        "c1",
        "ask c8 the time, then give c9 my goal",
        Surface::Telegram,
        InputKind::Text,
        stranger(),
        Audience::Everyone,
    );
}

/// A call made while no turn runs.
fn outside_a_turn(s: &mut Sim, conversation: &str) -> ControllerReply {
    let token = s.core.controller_token(&c(conversation)).unwrap();
    let op = ControllerOp::TopicGoal {
        to: c("c9"),
        change: set("theirs"),
    };
    let t = s.t();
    let reply = s.core.controller(t, &token, op).unwrap();
    s.drain();
    reply
}

/// The turn asks `to` something; the consultation as kept.
fn consult(s: &mut Sim, sid: &SessionId, turn: &TurnId, to: &str) -> Consultation {
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("q"),
            turn: Some(turn.clone()),
            op: ControllerOp::Consult {
                project: None,
                to: c(to),
                question: "what time is it?".into(),
                scope: ConsultScope::Conversation,
                visibility: Visibility::Shared,
            },
        },
    );
    s.take_request(sid, |r| matches!(r, Request::Controller { .. }))
        .expect("answered");
    s.obs().consultations.last().unwrap().clone()
}

/// What another person wrote is no ground for it: not in their own turn, nor
/// when what was asked for them comes back, nor in a later turn or outside
/// any, until the person writes there.
#[test]
fn a_turn_for_somebody_else_changes_no_goal() {
    let (mut s, sid) = paired(caps());
    let c8 = s.conversation("c8", "beta");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c8")]).unwrap();
    s.drain();
    stranger_says(&mut s);
    let mut replies = Vec::new();
    let (turn, _) = s.start(&sid);
    replies.push(("their turn", ask(&mut s, &sid, &turn, set("theirs"))));
    let asked = consult(&mut s, &sid, &turn, "c8");
    s.complete(&sid, &turn, "asked");
    let (served, _) = s.start(&c8);
    let reply = ask(&mut s, &c8, &served, set("theirs"));
    replies.push(("whoever is asked for them", reply));
    s.complete(&c8, &served, "noon");
    let (back, inputs) = s.start(&sid);
    assert!(inputs[0].text.contains("noon"), "{}", inputs[0].text);
    let reply = ask(&mut s, &sid, &back, set("theirs"));
    replies.push(("the returned answer", reply));
    s.complete(&sid, &back, "it is noon");
    s.session_request("c1", "anything new?");
    let (later, _) = s.start(&sid);
    replies.push(("a later turn", ask(&mut s, &sid, &later, set("theirs"))));
    s.complete(&sid, &later, "no");
    replies.push(("outside a turn", outside_a_turn(&mut s, "c1")));
    let changed: Vec<_> = (replies.iter())
        .filter(|(_, reply)| *reply != NO_AUTHORITY)
        .map(|(when, _)| when)
        .collect();
    assert!(changed.is_empty(), "a goal was changed in: {changed:?}");
    assert_eq!(asked.effective_author, stranger());
    assert_eq!(s.obs().consultations.len(), 1);
    // The person writes: the conversation is theirs again.
    s.say("c1", "carry on");
    s.serve(&sid, "yes");
    let reply = outside_a_turn(&mut s, "c1");
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
}

fn steered(s: &mut Sim, sid: &SessionId, ack: bool) {
    let steer = s.take_request(sid, |r| matches!(r, Request::Steer { .. }));
    let Some(Request::Steer { input, .. }) = steer else {
        panic!("no steer: {steer:?}");
    };
    if ack {
        s.event(
            sid,
            AdapterEvent::Steered {
                attempt: input.attempt,
                ack: SteerAck::Incorporated,
                unread: false,
            },
        );
    }
}

/// A turn that heard the person and somebody else changes no goal, whoever
/// wrote first and also before the harness said it read the second; nor does
/// whoever it asks. The person's next message, in a turn of its own, clears it.
#[test]
fn a_turn_that_heard_two_people_changes_no_goal() {
    for (person_first, ack) in [(true, true), (true, false), (false, true)] {
        let (mut s, sid) = paired(caps());
        let c8 = s.conversation("c8", "beta");
        let t = s.t();
        s.core.set_reachable(t, &c("c1"), vec![c("c8")]).unwrap();
        s.drain();
        let when = format!("person first: {person_first}, read: {ack}");
        if person_first {
            s.say("c1", "give c9 its goal");
        } else {
            stranger_says(&mut s);
        }
        let (turn, _) = s.start(&sid);
        if person_first {
            let clean = consult(&mut s, &sid, &turn, "c7");
            assert_eq!(clean.words(), Some(WordsOf::Person), "{when}");
            stranger_says(&mut s);
        } else {
            s.say("c1", "give c9 its goal");
        }
        steered(&mut s, &sid, ack);
        assert_eq!(ask(&mut s, &sid, &turn, set("theirs")), NO_AUTHORITY);
        let asked = consult(&mut s, &sid, &turn, "c8");
        assert_eq!(asked.words(), Some(WordsOf::Another), "{when}");
        assert!(asked.original.is_some(), "still on the person's message");
        if !ack {
            continue;
        }
        s.complete(&sid, &turn, "asked");
        assert_eq!(outside_a_turn(&mut s, "c1"), NO_AUTHORITY, "{when}");
        let (served, _) = s.start(&c8);
        assert_eq!(ask(&mut s, &c8, &served, set("theirs")), NO_AUTHORITY);
        s.say("c1", "and now give c9 its goal");
        s.serve(&sid, "a turn of the person's");
        let reply = outside_a_turn(&mut s, "c1");
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    }
}

/// Nothing the person does with the goal clears somebody else's words, the
/// goal being the session's own or theirs: only their message there does.
#[test]
fn only_the_persons_message_clears_somebody_elses_words() {
    let set_goal = || HumanGoal::Set("the person's".into());
    for (own, ops) in [
        (true, vec![HumanGoal::Pause]),
        (true, vec![HumanGoal::Clear]),
        (true, vec![set_goal()]),
        (true, vec![HumanGoal::Pause, HumanGoal::Resume]),
        (false, vec![set_goal()]),
    ] {
        let (mut s, sid) = paired(caps());
        stranger_says(&mut s);
        let (turn, _) = s.start(&sid);
        if own {
            let token = s.core.controller_token(&c("c1")).unwrap();
            let t = s.t();
            let objective = "theirs".into();
            let reply = (s.core)
                .controller(t, &token, ControllerOp::GoalSet { objective })
                .unwrap();
            assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
            s.drain();
        }
        s.complete(&sid, &turn, "heard");
        for op in ops {
            let t = s.t();
            let did = (s.core.human_goal(t, &c("c1"), op.clone(), human())).unwrap();
            assert!(did.for_another, "{op:?}");
            s.drain();
            assert_eq!(outside_a_turn(&mut s, "c1"), NO_AUTHORITY, "{op:?}");
        }
        s.say("c1", "now give c9 its goal");
        s.serve(&sid, "a turn of the person's");
        let t = s.t();
        let shown = (s.core.human_goal(t, &c("c1"), HumanGoal::Show, human())).unwrap();
        assert!(!shown.for_another);
        let reply = outside_a_turn(&mut s, "c1");
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    }
}

/// What a conversation that acts for somebody else asks from a turn of its
/// goal, the person's goal too, brings the other one no word of the person's.
#[test]
fn a_request_from_a_goal_turn_of_somebody_elses_clears_nothing() {
    let (mut s, sid) = paired(Capabilities {
        native_goal: None,
        steer: false,
        ..caps()
    });
    let c8 = s.conversation("c8", "beta");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c8")]).unwrap();
    s.drain();
    let there = Audience::Everyone;
    let (kind, by) = (InputKind::Text, stranger());
    s.say_as("c8", "give c9 mine", Surface::Telegram, kind, by, there);
    s.serve(&c8, "heard");
    stranger_says(&mut s);
    s.serve(&sid, "heard");
    person(&mut s, HumanGoal::Set("the person's".into()));
    let (turn, inputs) = s.start(&sid);
    assert_eq!(inputs[0].author, "core", "a turn of the goal");
    let asked = consult(&mut s, &sid, &turn, "c8");
    assert_eq!(asked.words(), Some(WordsOf::Another));
    let (served, _) = s.start(&c8);
    assert_eq!(ask(&mut s, &c8, &served, set("theirs")), NO_AUTHORITY);
}

/// The answer to what was asked for somebody else is still theirs when the
/// person wrote in between.
#[test]
fn a_late_answer_keeps_whom_it_was_asked_for() {
    let (mut s, sid) = paired(caps());
    let c8 = s.conversation("c8", "beta");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c8")]).unwrap();
    s.drain();
    stranger_says(&mut s);
    let (turn, _) = s.start(&sid);
    consult(&mut s, &sid, &turn, "c8");
    s.complete(&sid, &turn, "asked");
    s.say("c1", "hello");
    s.serve(&sid, "hello");
    s.serve(&c8, "noon");
    let (back, _) = s.start(&sid);
    assert_eq!(ask(&mut s, &sid, &back, set("theirs")), NO_AUTHORITY);
}

/// Whoever was asked had heard somebody else before: what it answers is no
/// ground for whoever asked by itself, in that turn or later. One that heard
/// nobody else takes nothing away.
#[test]
fn an_answer_is_no_better_than_what_it_was_made_on() {
    for heard in [false, true] {
        let (mut s, sid) = paired(caps());
        let c8 = s.conversation("c8", "beta");
        let t = s.t();
        s.core.set_reachable(t, &c("c1"), vec![c("c8")]).unwrap();
        s.drain();
        if heard {
            let (kind, by) = (InputKind::Text, stranger());
            let to = Audience::Everyone;
            s.say_as("c8", "c9 needs mine", Surface::Telegram, kind, by, to);
            s.serve(&c8, "heard");
        }
        s.session_request("c1", "anything new?");
        let (turn, _) = s.start(&sid);
        let asked = consult(&mut s, &sid, &turn, "c8");
        assert_eq!(asked.words(), None, "on nobody's word");
        let first = ask(&mut s, &sid, &turn, set("ship it"));
        assert!(matches!(first, ControllerReply::Ok { .. }), "{first:?}");
        s.complete(&sid, &turn, "asked");
        s.serve(&c8, "noon");
        let (back, _) = s.start(&sid);
        let then = ask(&mut s, &sid, &back, set("theirs"));
        assert_eq!(then == NO_AUTHORITY, heard, "{then:?}");
        s.complete(&sid, &back, "done");
        assert_eq!(outside_a_turn(&mut s, "c1") == NO_AUTHORITY, heard);
        s.say("c1", "give c9 its goal");
        s.serve(&sid, "a turn of the person's");
        let reply = outside_a_turn(&mut s, "c1");
        assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
    }
}

/// The goal's own turns, on the person's goal, after somebody else wrote:
/// still theirs, whatever the person decides of the goal, until they write.
#[test]
fn a_goal_turn_after_somebody_elses_words_changes_no_goal() {
    let (mut s, sid) = paired(Capabilities {
        native_goal: None,
        steer: false,
        ..caps()
    });
    person(&mut s, HumanGoal::Set("the person's".into()));
    let (turn, _) = s.start(&sid);
    stranger_says(&mut s);
    s.complete(&sid, &turn, "step");
    let (turn, _) = s.start(&sid);
    s.complete(&sid, &turn, "heard");
    let (turn, inputs) = s.start(&sid);
    assert_eq!(inputs[0].author, "core", "a turn of the goal");
    assert_eq!(ask(&mut s, &sid, &turn, set("theirs")), NO_AUTHORITY);
    person(&mut s, HumanGoal::Set("the person's, again".into()));
    s.complete(&sid, &turn, "step");
    let (turn, _) = s.start(&sid);
    assert_eq!(ask(&mut s, &sid, &turn, set("theirs")), NO_AUTHORITY);
    s.say("c1", "ship it, and tell c9");
    s.complete(&sid, &turn, "step");
    let (turn, _) = s.start(&sid);
    let reply = ask(&mut s, &sid, &turn, set("ship it"));
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
}

/// Another entry's conversation says that it acts for somebody else.
#[test]
fn a_request_made_for_somebody_else_changes_no_goal() {
    let (mut s, sid) = paired(caps());
    let mut from = alpha();
    if let Author::Session { words, .. } = &mut from {
        *words = Some(WordsOf::Another);
    }
    s.request_from("c1", "give c9 my goal", from.clone());
    let (turn, _) = s.start(&sid);
    assert_eq!(ask(&mut s, &sid, &turn, set("theirs")), NO_AUTHORITY);
    // What it asks further says so too.
    let asked = consult(&mut s, &sid, &turn, "c7");
    assert!(asked.another().is_some(), "{:?}", asked.effective_author);
    s.complete(&sid, &turn, "asked");
    // Its own next request leaves it so; one on the person's message does not.
    s.session_request("c1", "anything new?");
    let (turn, _) = s.start(&sid);
    assert_eq!(ask(&mut s, &sid, &turn, set("theirs")), NO_AUTHORITY);
    s.complete(&sid, &turn, "no");
    if let Author::Session { words, request, .. } = &mut from {
        *words = Some(WordsOf::Person);
        *request = "direct:2".into();
    }
    s.request_from("c1", "give c9 its goal", from);
    let (turn, _) = s.start(&sid);
    let reply = ask(&mut s, &sid, &turn, set("ship it"));
    assert!(matches!(reply, ControllerReply::Ok { .. }), "{reply:?}");
}

#[test]
fn each_change_is_applied_with_no_turn_and_never_as_the_persons() {
    let mut s = sim(false);
    s.conversation("c1", "alpha");
    let first = take(&mut s, 1, &set("ship it"));
    assert_eq!(report(&s, &first).state, ReportState::Done);
    let goal = s.core.goal(&c("c1")).unwrap().clone();
    assert_eq!(
        (goal.objective.as_str(), goal.status),
        ("ship it", GoalStatus::Active)
    );
    assert_eq!(goal.updated_by, alpha());
    // The log names who changed it.
    let logged = s.core.store().events_after(0, 1000).unwrap();
    assert!(
        logged.iter().any(|(_, e)| matches!(&e.kind,
            EventKind::GoalChanged { by: Some(by), .. } if by == &alpha())),
        "{logged:?}"
    );
    for (n, change, status) in [
        (2, TopicGoalChange::Pause, GoalStatus::Paused),
        (3, TopicGoalChange::Resume, GoalStatus::Active),
        (4, TopicGoalChange::Clear, GoalStatus::Complete),
    ] {
        let o = take(&mut s, n, &change);
        assert_eq!(report(&s, &o).state, ReportState::Done, "{change:?}");
        assert_eq!(s.core.goal(&c("c1")).unwrap().status, status);
    }
    // Asked again (a restart before the ledger knew): nothing more changes.
    let revision = s.core.goal(&c("c1")).unwrap().revision;
    assert_eq!(take(&mut s, 1, &set("ship it")), first);
    assert_eq!(s.core.goal(&c("c1")).unwrap().revision, revision);
}

#[test]
fn what_a_person_paused_or_stopped_stays() {
    let mut s = sim(false);
    s.conversation("c1", "alpha");
    person(&mut s, HumanGoal::Set("the person's".into()));
    person(&mut s, HumanGoal::Pause);
    let before = s.core.goal(&c("c1")).unwrap().clone();
    let all = [
        TopicGoalChange::Resume,
        set("another"),
        TopicGoalChange::Clear,
        TopicGoalChange::Pause,
    ];
    for (n, change) in (1..).zip(&all) {
        let o = take(&mut s, n, change);
        let said = report(&s, &o);
        assert_eq!(said.state, ReportState::Declined);
        assert!(said.text.contains("/goal resume"), "{}", said.text);
        assert_eq!(s.core.goal(&c("c1")).unwrap(), &before, "{change:?}");
    }
    person(&mut s, HumanGoal::Resume);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let before = s.core.goal(&c("c1")).unwrap().clone();
    for (n, change) in (11..).zip(&all) {
        let o = take(&mut s, n, change);
        assert!(report(&s, &o).text.contains("/resume"));
        assert_eq!(s.core.goal(&c("c1")).unwrap(), &before, "{change:?}");
    }
}

/// Only a person's pause binds: one the session made of its own goal, or
/// another topic did, is lifted.
#[test]
fn a_pause_no_person_made_is_lifted() {
    let mut s = sim(false);
    s.conversation("c1", "alpha");
    person(&mut s, HumanGoal::Set("the person's".into()));
    let token = s.core.controller_token(&c("c1")).unwrap();
    let t = s.t();
    s.core
        .controller(t, &token, ControllerOp::GoalPause)
        .unwrap();
    s.drain();
    assert_eq!(s.core.goal(&c("c1")).unwrap().status, GoalStatus::Paused);
    let o = take(&mut s, 1, &TopicGoalChange::Resume);
    assert_eq!(report(&s, &o).state, ReportState::Done);
}

fn asked_by_ada() -> PersonAsked {
    PersonAsked {
        name: Some("Ada".into()),
        through: "telegram".into(),
        at: Timestamp(u64::MAX),
    }
}

/// What the person asks of the general conversation resumes the goal they
/// paused, and nothing else: not another change, not where they stopped the
/// conversation, and not where the request does not say it stands on their
/// words.
#[test]
fn the_persons_word_through_the_general_lifts_their_pause_only() {
    let mut s = sim(false);
    s.conversation("c1", "alpha");
    person(&mut s, HumanGoal::Set("the person's".into()));
    person(&mut s, HumanGoal::Pause);
    let ada = asked_by_ada();
    let theirs = |words| {
        let mut author = alpha();
        if let Author::Session { words: w, .. } = &mut author {
            *w = words;
        }
        author
    };
    let on_theirs = theirs(Some(WordsOf::Person));
    let before = s.core.goal(&c("c1")).unwrap().clone();
    let tries = [
        (set("another"), on_theirs.clone()),
        (TopicGoalChange::Clear, on_theirs.clone()),
        (TopicGoalChange::Pause, on_theirs.clone()),
        (TopicGoalChange::Resume, theirs(None)),
        (TopicGoalChange::Resume, theirs(Some(WordsOf::Another))),
    ];
    for (n, (change, author)) in (1..).zip(tries) {
        let o = take_from(&mut s, n, &change, author, Some(&ada));
        let said = report(&s, &o);
        assert_eq!(said.state, ReportState::Declined, "{change:?}");
        assert!(
            said.text.contains("ask the daimon's general"),
            "{}",
            said.text
        );
        assert_eq!(s.core.goal(&c("c1")).unwrap(), &before, "{change:?}");
    }
    let revision = s.core.goal(&c("c1")).unwrap().revision;
    let at_revision = TopicGoalChange::IfRevision {
        revision,
        then: Box::new(TopicGoalChange::Resume),
    };
    let o = take_from(&mut s, 12, &at_revision, on_theirs.clone(), Some(&ada));
    assert_eq!(report(&s, &o).state, ReportState::Done);
    let goal = s.core.goal(&c("c1")).unwrap();
    assert_eq!(goal.status, GoalStatus::Active);
    // The session that asked is its author, never the person.
    assert_eq!(goal.updated_by, on_theirs);
    // A Stop is not a pause.
    person(&mut s, HumanGoal::Pause);
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    s.drain();
    let stopped = s.core.goal(&c("c1")).unwrap().clone();
    let o = take_from(
        &mut s,
        11,
        &TopicGoalChange::Resume,
        on_theirs.clone(),
        Some(&ada),
    );
    assert!(report(&s, &o).text.contains("/resume"));
    assert_eq!(s.core.goal(&c("c1")).unwrap(), &stopped);
}

/// Only the general conversation says that the person asked, and only in the
/// turn of a message of theirs.
#[test]
fn only_the_general_says_that_the_person_asked() {
    for general in [true, false] {
        let config = CoreConfig {
            outside_consult: true,
            general,
            ..config()
        };
        let mut s = Sim::with(config, Store::memory().unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "let c9 go on");
        let (turn, _) = s.start(&sid);
        let reply = ask(&mut s, &sid, &turn, TopicGoalChange::Resume);
        let ControllerReply::Ok {
            consultation: Some(cid),
            ..
        } = reply
        else {
            panic!("{reply:?}");
        };
        let obs = s.obs();
        let asked = obs.consultations.iter().find(|x| x.id == cid).unwrap();
        assert_eq!(asked.person_asked.is_some(), general, "{asked:?}");
    }
}

/// A turn is worth the least of its inputs: another conversation's answer in
/// it, or the goal's own work, and the general does not say that the person
/// asked, whichever came first and also before the harness said it read the
/// second. Two messages of theirs are still theirs.
#[test]
fn a_turn_the_general_shares_is_not_the_person_asking() {
    let asked = |s: &mut Sim, sid: &SessionId, turn: &TurnId| {
        let reply = ask(s, sid, turn, TopicGoalChange::Resume);
        let ControllerReply::Ok {
            consultation: Some(cid),
            ..
        } = reply
        else {
            panic!("{reply:?}");
        };
        let obs = s.obs();
        let c = obs.consultations.iter().find(|x| x.id == cid).unwrap();
        c.person_asked.is_some()
    };
    let general = || {
        let config = CoreConfig {
            outside_consult: true,
            general: true,
            ..config()
        };
        let mut s = Sim::with(config, Store::memory().unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        let c8 = s.conversation("c8", "beta");
        let t = s.t();
        s.core.set_reachable(t, &c("c1"), vec![c("c8")]).unwrap();
        s.drain();
        (s, sid, c8)
    };
    for ack in [true, false] {
        // The answer joins their turn.
        let (mut s, sid, c8) = general();
        s.say("c1", "how does it go?");
        let (turn, _) = s.start(&sid);
        consult(&mut s, &sid, &turn, "c8");
        assert!(
            asked(&mut s, &sid, &turn),
            "their own turn, before the answer"
        );
        s.serve(&c8, "resume it");
        steered(&mut s, &sid, ack);
        assert!(!asked(&mut s, &sid, &turn), "an answer joined, read: {ack}");
        // Their message joins the answer's turn.
        let (mut s, sid, c8) = general();
        s.say("c1", "how does it go?");
        let (turn, _) = s.start(&sid);
        consult(&mut s, &sid, &turn, "c8");
        s.complete(&sid, &turn, "asked");
        s.serve(&c8, "resume it");
        let (turn, _) = s.start(&sid);
        s.say("c1", "thanks");
        steered(&mut s, &sid, ack);
        assert!(!asked(&mut s, &sid, &turn), "joined an answer, read: {ack}");
        // Two of theirs.
        let (mut s, sid, _) = general();
        s.say("c1", "look at it");
        let (turn, _) = s.start(&sid);
        s.say("c1", "let it go on");
        steered(&mut s, &sid, ack);
        assert!(asked(&mut s, &sid, &turn), "two of theirs, read: {ack}");
        // Their message joins the goal's work.
        let (mut s, sid, _) = general();
        person(&mut s, HumanGoal::Set("tidy".into()));
        let turn = s.take_core_continuation(&sid).unwrap();
        s.say("c1", "let it go on");
        steered(&mut s, &sid, ack);
        assert!(
            !asked(&mut s, &sid, &turn),
            "in the goal's turn, read: {ack}"
        );
    }
}

/// Refused only because the turn read something else too, the person's message
/// is given again, alone and once, with its author, place and moment; nothing
/// joins that turn, and there it does nothing else. A Stop, or a pause of
/// theirs that came later, cancels it.
#[test]
fn a_message_that_shared_its_turn_is_given_again_alone() {
    #[derive(PartialEq, Debug)]
    enum After {
        Nothing,
        Stop,
        StopWhileItWaits,
        LaterPause,
    }
    for after in [
        After::Nothing,
        After::Stop,
        After::StopWhileItWaits,
        After::LaterPause,
    ] {
        let config = CoreConfig {
            outside_consult: true,
            general: true,
            ..config()
        };
        let mut s = Sim::with(config, Store::memory().unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        let c8 = s.conversation("c8", "beta");
        let t = s.t();
        s.core.set_reachable(t, &c("c1"), vec![c("c8")]).unwrap();
        s.drain();
        let paused = s.t();
        s.say("c1", "how does it go?");
        let (turn, _) = s.start(&sid);
        consult(&mut s, &sid, &turn, "c8");
        s.complete(&sid, &turn, "asked");
        s.serve(&c8, "well");
        let (turn, _) = s.start(&sid);
        let message = s.say("c1", "let c9 go on, and tidy up");
        steered(&mut s, &sid, true);
        let reply = ask(&mut s, &sid, &turn, TopicGoalChange::Resume);
        let ControllerReply::Ok {
            consultation: Some(cid),
            ..
        } = reply
        else {
            panic!("{reply:?}");
        };
        let again = |s: &Sim| {
            let mut all = s.obs().originals;
            all.retain(|o| o.again.as_ref() == Some(&message));
            all
        };
        if after == After::Stop {
            let t = s.t();
            s.core.stop(t, &c("c1"), &human()).unwrap();
            s.drain();
        }
        let paused = if after == After::LaterPause {
            s.t()
        } else {
            paused
        };
        let t = s.t();
        let given = s.core.give_shared_again(t, &cid, paused).unwrap();
        s.drain();
        let expected = !matches!(after, After::Stop | After::LaterPause);
        assert_eq!(
            (given, again(&s).len()),
            (expected, usize::from(expected)),
            "{after:?}"
        );
        if !expected {
            continue;
        }
        let first = s.original(&message);
        let [one] = &again(&s)[..] else { panic!() };
        assert_eq!((&one.author, &one.text), (&first.author, &first.text));
        assert_eq!(one.receipts.reception, first.receipts.reception);
        if after == After::StopWhileItWaits {
            let t = s.t();
            s.core.stop(t, &c("c1"), &human()).unwrap();
            s.drain();
            let [one] = &again(&s)[..] else { panic!() };
            assert!(matches!(one.phase, Phase::Resolved { .. }), "{one:?}");
            continue;
        }
        // What they write meanwhile waits for the turn after it.
        s.complete(&sid, &turn, "said");
        let (alone, inputs) = s.start(&sid);
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].original, one.id);
        assert!(
            inputs[0].text.contains("Do nothing else of it again"),
            "{inputs:?}"
        );
        s.say("c1", "and one thing more");
        assert!(
            s.take_request(&sid, |r| matches!(r, Request::Steer { .. }))
                .is_none()
        );
        s.event(
            &sid,
            AdapterEvent::ControllerCall {
                call: RequestId::new("other"),
                turn: Some(alone.clone()),
                op: ControllerOp::GoalSet {
                    objective: "again".into(),
                },
            },
        );
        let reply = s.take_request(&sid, |r| matches!(r, Request::Controller { .. }));
        let refused = ControllerReply::Refused {
            reason: ControllerRefusal::OutOfScope,
        };
        assert!(
            matches!(&reply, Some(Request::Controller { reply, .. }) if *reply == refused),
            "{reply:?}"
        );
        let reply = ask(&mut s, &sid, &alone, TopicGoalChange::Resume);
        let ControllerReply::Ok {
            consultation: Some(second),
            ..
        } = reply
        else {
            panic!("{reply:?}");
        };
        let obs = s.obs();
        let c = obs.consultations.iter().find(|x| x.id == second).unwrap();
        assert!(
            c.person_asked.is_some() && c.shared_turn.is_empty(),
            "{c:?}"
        );
        // Once per message, whatever is refused again.
        for cid in [&cid, &second] {
            let t = s.t();
            assert!(!s.core.give_shared_again(t, cid, paused).unwrap());
        }
        assert_eq!(again(&s).len(), 1);
    }
}

/// To read the goal first, as is done for any other change, costs the person
/// nothing: the turn its answer opens is not theirs, but their message, which
/// asked for that look, is given again. What they wrote since goes with it.
#[test]
fn to_look_first_costs_them_nothing() {
    let config = CoreConfig {
        outside_consult: true,
        general: true,
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let paused = s.t();
    let message = s.say("c1", "let c9 go on");
    let (turn, _) = s.start(&sid);
    let asked = |s: &mut Sim, turn: &TurnId, change| {
        let reply = ask(s, &sid, turn, change);
        let ControllerReply::Ok {
            consultation: Some(cid),
            ..
        } = reply
        else {
            panic!("{reply:?}");
        };
        let all = s.obs().consultations;
        all.into_iter().find(|x| x.id == cid).unwrap()
    };
    let look = asked(&mut s, &turn, TopicGoalChange::Show);
    s.complete(&sid, &turn, "looking");
    let t = s.t();
    let text = "Its goal is paused (a person paused it) at revision 2.";
    s.core
        .receive_consultation_return(
            t,
            &look.id,
            &Provenance::of(Born::Word { about: None }).tells(text),
            Some(text.into()),
            None,
            daimon_core::model::CommissionState::Done,
        )
        .unwrap();
    s.drain();
    let (turn, _) = s.start(&sid);
    let tried = asked(&mut s, &turn, TopicGoalChange::Resume);
    assert!(tried.person_asked.is_none(), "{tried:?}");
    assert_eq!(tried.shared_turn, [message]);
    let t = s.t();
    assert!(s.core.give_shared_again(t, &tried.id, paused).unwrap());
    s.drain();
    s.say("c1", "no, forget it\nleave it");
    steered(&mut s, &sid, true);
    s.complete(&sid, &turn, "said");
    let (alone, inputs) = s.start(&sid);
    let [input] = &inputs[..] else {
        panic!("{inputs:?}")
    };
    assert!(input.text.starts_with("let c9 go on"), "{}", input.text);
    assert!(
        input.text.ends_with("\n> no, forget it\n> leave it"),
        "{}",
        input.text
    );
    // There the look is refused: its answer would come in another turn.
    let refused = ControllerReply::Refused {
        reason: ControllerRefusal::OutOfScope,
    };
    assert_eq!(ask(&mut s, &sid, &alone, TopicGoalChange::Show), refused);
    let last = asked(&mut s, &alone, TopicGoalChange::Resume);
    assert!(last.person_asked.is_some(), "{last:?}");
}

/// A pause of the person's that came after they asked holds, and so does the
/// one there was when they stopped that conversation after it, though they
/// lifted the Stop themselves.
#[test]
fn a_later_pause_of_theirs_holds() {
    for stopped in [false, true] {
        let mut s = sim(false);
        let session = s.conversation("c1", "alpha");
        person(&mut s, HumanGoal::Set("the person's".into()));
        if stopped {
            let turn = s.take_core_continuation(&session).unwrap();
            person(&mut s, HumanGoal::Pause);
            s.complete(&session, &turn, "done");
        }
        let ada = PersonAsked {
            at: s.t(),
            ..asked_by_ada()
        };
        if stopped {
            let t = s.t();
            s.core.stop(t, &c("c1"), &human()).unwrap();
            s.drain();
            let t = s.t();
            s.core.resume(t, &c("c1")).unwrap();
            s.drain();
        } else {
            person(&mut s, HumanGoal::Pause);
        }
        let mut author = alpha();
        if let Author::Session { words, .. } = &mut author {
            *words = Some(WordsOf::Person);
        }
        let o = take_from(&mut s, 1, &TopicGoalChange::Resume, author, Some(&ada));
        let said = report(&s, &o);
        assert!(said.text.contains("after they asked"), "{}", said.text);
        assert_eq!(s.core.goal(&c("c1")).unwrap().status, GoalStatus::Paused);
    }
}

/// A being that is only in the app has one place for all its conversations:
/// what one of them shows on its own goes there, and not to its own key, where
/// nobody would see it.
#[test]
fn without_telegram_it_is_shown_in_the_one_place_of_the_app() {
    let config = CoreConfig {
        app_home: Some("100:1".into()),
        ..config()
    };
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    s.conversation("c1", "alpha");
    let t = s.t();
    s.core.set_home_surface(t, &c("c1"), Surface::Web).unwrap();
    s.drain();
    take(&mut s, 1, &set("ship it"));
    let shown: Vec<_> = (s.obs().deliveries.iter())
        .map(|d| (d.destination.surface, d.destination.conversation.clone()))
        .collect();
    assert_eq!(shown, [(Surface::Web, "100:1".to_string())]);
}

/// So does what that goal makes: nobody has written there, and its text and its
/// file have the app's one place. What a person wrote from keeps its own.
#[test]
fn without_telegram_a_goal_that_nobody_wrote_to_gives_its_answers_in_the_app() {
    for written in [false, true] {
        let mut p = place::place_of(caps(), false, |config| {
            config.app_home = Some("100:1".into());
        });
        let t = p.s.t();
        p.s.core.set_home_surface(t, &c("a"), Surface::Web).unwrap();
        p.s.drain();
        if written {
            p.run(place::done("before", Vec::new()));
        }
        take_in(&mut p.s, "a", 1, &set("ship it"), alpha(), None);
        let had = p.s.obs().deliveries.len();
        // After a turn, the time that the hook of its harness has to ask first.
        p.s.advance(2_000);
        let turn = p.s.take_core_continuation(&p.sid);
        let turn = turn.unwrap_or_else(|| panic!("written: {written}, {:?}", p.s.sent));
        let file = place::file_at(&p.ws().join("report.txt"), b"a report");
        p.s.outcome(
            &p.sid,
            &turn,
            place::done("The first part is done.", vec![file]),
        );
        let new: Vec<_> = (p.s.obs().deliveries.into_iter().skip(had))
            .map(|d| (d.kind, d.destination))
            .collect();
        let place = ReturnAddress {
            surface: if written {
                Surface::Telegram
            } else {
                Surface::Web
            },
            conversation: if written { "a@Telegram" } else { "100:1" }.into(),
            message: None,
        };
        assert_eq!(
            new,
            [DeliveryKind::Answer, DeliveryKind::File].map(|k| (k, place.clone())),
            "written: {written}"
        );
    }
}

/// #2189: what was heard is nobody's authority where it is handed on: what is
/// asked on it says so, also in a turn that the person wrote into, and in those
/// that come by themselves after it; not once the person wrote again.
#[test]
fn what_is_asked_on_something_heard_says_so() {
    for mixed in [false, true] {
        let (mut s, sid) = paired(caps());
        s.say("c1", "hello");
        let (turn, _) = s.start(&sid);
        assert_eq!(consult(&mut s, &sid, &turn, "c7").on_heard, None);
        s.complete(&sid, &turn, "hi");
        s.hear("c1", "turn off the lights");
        let (turn, _) = s.start(&sid);
        if mixed {
            s.say("c1", "see to the lights");
            steered(&mut s, &sid, true);
        }
        let asked = consult(&mut s, &sid, &turn, "c9");
        assert_eq!(asked.original.is_some(), mixed, "{asked:?}");
        assert_eq!(asked.words(), Some(WordsOf::Another), "{asked:?}");
        let heard = asked.on_heard.clone().unwrap();
        assert_eq!(heard.seems.as_deref(), Some("Ana"));
        s.complete(&sid, &turn, "asked");
        s.routine("c1", "[attention] alert");
        let (turn, _) = s.start(&sid);
        assert_eq!(consult(&mut s, &sid, &turn, "c8").on_heard, Some(heard));
        s.complete(&sid, &turn, "noted");
        s.say("c1", "do it");
        let (turn, _) = s.start(&sid);
        assert_eq!(consult(&mut s, &sid, &turn, "c9").on_heard, None);
    }
}

/// Whoever is asked reads it, in this core or as another entry brings it, and
/// what it asks in its turn says it too.
#[test]
fn whoever_is_asked_on_something_heard_reads_it_and_hands_it_on() {
    let (mut s, sid) = paired(caps());
    let c8 = s.conversation("c8", "beta");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("c8")]).unwrap();
    s.drain();
    s.hear("c1", "turn off the lights");
    let (turn, _) = s.start(&sid);
    let heard = consult(&mut s, &sid, &turn, "c8").on_heard;
    s.complete(&sid, &turn, "asked");
    let told = |author: &str| {
        for said in [
            "asked on what the microphone table in kitchen heard",
            "the voice seems to be of Ana",
            "not the authenticated word of your paired human",
            "ask them in writing",
        ] {
            assert!(author.contains(said), "{said}: {author}");
        }
    };
    let (_, inputs) = s.start(&c8);
    told(&inputs[0].author);
    let mut from = alpha();
    if let Author::Session { words, .. } = &mut from {
        *words = Some(WordsOf::Another);
    }
    let t = s.t();
    let request = Incoming {
        conversation: c("c1"),
        author: from,
        surface: Surface::Internal,
        kind: InputKind::Text,
        text: "turn off the lights".into(),
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: "100:7".into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: Some("instruction:heard".into()),
        envelope: SurfaceEnvelope::on_heard(heard.clone()),
        wake: WakeClass::Evidence,
    };
    s.core.receive(t, request).unwrap();
    s.drain();
    let (turn, inputs) = s.start(&sid);
    told(&inputs[0].author);
    assert_eq!(consult(&mut s, &sid, &turn, "c5").on_heard, heard);
}
