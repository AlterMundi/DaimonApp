//! `g-session-self-goal`: one conversation changes another's goal, on the
//! person's word or by their standing grant to every conversation of theirs,
//! never for somebody else, and never what the person paused or stopped.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::contract::{
    AdapterEvent, BaseContext, ClientIdentifier, ControllerOp, ControllerRefusal, ControllerReply,
    PairedHuman, Request, TopicGoalChange,
};
use daimon_core::engine::{HumanGoal, Incoming};
use daimon_core::events::EventKind;
use daimon_core::ids::{HumanId, OriginalId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    Audience, Author, GoalStatus, InputKind, Phase, Report, ReportState, ReturnAddress, Surface,
    WakeClass,
};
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
    }
}

/// The request `n` of Alpha, as this conversation's entry takes it.
fn take(s: &mut Sim, n: u32, change: &TopicGoalChange) -> OriginalId {
    let incoming = Incoming {
        conversation: c("c1"),
        author: alpha(),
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
    let o = s.core.take_topic_goal(t, incoming, change).unwrap();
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

/// What another person wrote is no ground for it, also once what was asked
/// for them comes back.
#[test]
fn a_turn_for_somebody_else_changes_no_goal() {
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
    let mut s = Sim::with(config, Store::memory().unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    let stranger = Author::Human {
        id: HumanId::new("200"),
    };
    let (surface, everyone) = (Surface::Telegram, Audience::Everyone);
    s.say_as(
        "c1",
        "give c9 my goal",
        surface,
        InputKind::Text,
        stranger,
        everyone,
    );
    let (turn, _) = s.start(&sid);
    assert_eq!(ask(&mut s, &sid, &turn, set("theirs")), NO_AUTHORITY);
    assert!(s.obs().consultations.is_empty());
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
