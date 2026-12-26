//! What the conversation that coordinates others is bound by: requests open
//! at once, an arbiter's quota, the revision of a goal it changes, and whose
//! words the messages of a heartbeat are.

mod common;

use common::{Sim, c, caps, config};
use daimon_core::contract::{
    AdapterEvent, ControllerOp, ControllerRefusal, ControllerReply, Request, TopicGoalChange,
};
use daimon_core::engine::{ArbiterQuota, Incoming};
use daimon_core::ids::{OriginalId, RequestId, SessionId, TurnId};
use daimon_core::model::{
    Audience, Author, ConsultScope, GoalStatus, InputKind, PEER_MESSAGES, Phase, Report,
    ReportState, ReturnAddress, Surface, Visibility, WakeClass, WordsOf,
};
use daimon_core::{CoreConfig, Store};

const DAY: u64 = 24 * 3_600_000;

fn sim(config: CoreConfig) -> Sim {
    Sim::with(config, Store::memory().unwrap(), caps())
}

fn call(s: &mut Sim, sid: &SessionId, turn: &TurnId, op: ControllerOp) -> ControllerReply {
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new("k"),
            turn: Some(turn.clone()),
            op,
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no reply: {other:?}"),
    }
}

fn consult(to: &str) -> ControllerOp {
    ControllerOp::Consult {
        to: c(to),
        question: format!("work for {to}"),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Private,
        project: None,
    }
}

/// Over the bound a request waits in order and is sent by itself, with the
/// person's word behind it, when another one closes.
#[test]
fn requests_over_the_bound_wait_and_are_sent_in_order() {
    let mut s = sim(CoreConfig {
        outside_consult: true,
        open_requests_limit: 2,
        ..config()
    });
    let sid = s.conversation("c1", "alpha");
    let person = s.say("c1", "have all four do it");
    let (turn, _) = s.start(&sid);
    let mut ids = Vec::new();
    for to in ["t1", "t2", "t3", "t4"] {
        match call(&mut s, &sid, &turn, consult(to)) {
            ControllerReply::Ok {
                consultation: Some(id),
                note,
                ..
            } => {
                assert_eq!(note.is_some(), ids.len() >= 2, "{note:?}");
                ids.push(id);
            }
            other => panic!("not asked: {other:?}"),
        }
    }
    let out = |s: &Sim| -> Vec<String> {
        let all = s.obs().consultations;
        let sent = all.iter().filter(|c| c.to != c.from);
        sent.map(|c| c.to.0.clone()).collect()
    };
    s.advance(1_000);
    assert_eq!(out(&s), ["t1", "t2"]);
    for (closed, now) in [(0, 3), (1, 4)] {
        let op = ControllerOp::Report {
            commission: ids[closed].0.clone(),
            state: ReportState::Done,
            text: "seen".into(),
        };
        assert!(matches!(
            call(&mut s, &sid, &turn, op),
            ControllerReply::Ok { .. }
        ));
        s.advance(1_000);
        assert_eq!(out(&s).len(), now, "{:?}", out(&s));
    }
    assert_eq!(out(&s), ["t1", "t2", "t3", "t4"]);
    let all = s.obs().consultations;
    assert!(all.iter().all(|c| c.original.as_ref() == Some(&person)));
}

fn asks(s: &mut Sim, from: &str, n: u32) -> OriginalId {
    let incoming = Incoming {
        conversation: c("c1"),
        author: Author::Session {
            id: from.into(),
            name: Some(from.to_uppercase()),
            request: format!("direct:{from}:{n}"),
            parent: None,
            depth: 0,
            arbiter: true,
            words: None,
        },
        surface: Surface::Internal,
        kind: InputKind::Text,
        text: "which of the two?".into(),
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: from.into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: Some(format!("instruction:{from}:{n}")),
        envelope: None,
        wake: WakeClass::Evidence,
    };
    let t = s.t();
    let o = s.core.receive(t, incoming).unwrap().original;
    s.drain();
    o
}

/// The one report of a request that was declined unread.
fn declined(s: &Sim, id: &OriginalId) -> Option<Report> {
    let obs = s.obs();
    let o = obs.originals.iter().find(|o| &o.id == id).unwrap();
    let report = o.commission.as_ref()?.reports.first()?.clone();
    assert!(o.phase == Phase::Answered && o.attempts.is_empty(), "{o:?}");
    assert_eq!(report.state, ReportState::Declined);
    Some(report)
}

#[test]
fn an_arbiter_counts_what_each_one_asks_and_declines_over_its_quota() {
    let mut s = sim(CoreConfig {
        arbiter_quota: ArbiterQuota {
            daily: Some(2),
            weekly: Some(3),
        },
        ..config()
    });
    s.conversation("c1", "alpha");
    // Not an arbiter: nothing is counted.
    for n in 0..4 {
        let o = asks(&mut s, "t0", n);
        assert!(declined(&s, &o).is_none());
    }
    assert!(s.core.arbiter_usage(&c("c1")).is_empty());
    let t = s.t();
    s.core.set_arbiter(t, &c("c1"), true).unwrap();
    // A Monday, 00:00 UTC, so the week holds the three days below.
    let now = s.t().0;
    let monday = (now / DAY + 7 - (now / DAY + 3) % 7) * DAY;
    s.advance(monday - now + 1_000);
    let first = asks(&mut s, "t1", 1);
    let second = asks(&mut s, "t1", 2);
    let third = asks(&mut s, "t1", 3);
    assert!(declined(&s, &first).is_none() && declined(&s, &second).is_none());
    let said = declined(&s, &third).unwrap().text;
    assert!(
        said.contains("2 of 2 today")
            && said.contains("not charged")
            && said.contains("It opens at 21:00 on ")
            && said.contains("goal_wait with seconds "),
        "{said}"
    );
    // Another conversation has its own, and one asked again is the same one.
    let other = asks(&mut s, "t2", 1);
    assert!(declined(&s, &other).is_none());
    assert_eq!(asks(&mut s, "t1", 3), third);
    let of = |s: &Sim, who: &str| {
        let used = s.core.arbiter_usage(&c("c1"));
        let one = used.into_iter().find(|(id, _)| id == who).unwrap().1;
        (one.day, one.week)
    };
    assert_eq!((of(&s, "t1"), of(&s, "t2")), ((2, 2), (1, 1)));
    s.advance(DAY);
    let fourth = asks(&mut s, "t1", 4);
    assert!(declined(&s, &fourth).is_none());
    let fifth = asks(&mut s, "t1", 5);
    let said = declined(&s, &fifth).unwrap().text;
    assert!(said.contains("3 of 3 this week"), "{said}");
    s.advance(7 * DAY);
    let sixth = asks(&mut s, "t1", 6);
    assert!(declined(&s, &sixth).is_none());
}

/// The goal of a conversation, changed or read by another one.
fn take(s: &mut Sim, n: u32, change: &TopicGoalChange) -> Report {
    let mut incoming = Incoming {
        conversation: c("c1"),
        author: Author::Session {
            id: "t1".into(),
            name: Some("Alpha".into()),
            request: "direct:1".into(),
            parent: None,
            depth: 0,
            arbiter: false,
            words: None,
        },
        surface: Surface::Internal,
        kind: InputKind::Text,
        text: change.words(),
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: Surface::Internal,
            conversation: "t1".into(),
            message: None,
        },
        audience: Audience::Everyone,
        dedup: None,
        envelope: None,
        wake: WakeClass::Evidence,
    };
    incoming.dedup = Some(format!("instruction:{n}"));
    let t = s.t();
    let id = s.core.take_topic_goal(t, incoming, change, None).unwrap();
    s.drain();
    let obs = s.obs();
    let o = obs.originals.iter().find(|o| o.id == id).unwrap();
    o.commission.as_ref().unwrap().reports[0].clone()
}

#[test]
fn a_goal_changes_only_at_the_revision_that_was_read() {
    let mut s = sim(config());
    s.conversation("c1", "alpha");
    let at = |revision, then| TopicGoalChange::IfRevision {
        revision,
        then: Box::new(then),
    };
    let set = |o: &str| TopicGoalChange::Set {
        objective: o.into(),
    };
    let said = take(&mut s, 1, &TopicGoalChange::Show);
    assert_eq!(said.state, ReportState::Done);
    assert!(said.text.contains("no goal (revision 0)"), "{}", said.text);
    assert_eq!(
        take(&mut s, 2, &at(0, set("ship it"))).state,
        ReportState::Done
    );
    let goal = |s: &Sim| s.core.goal(&c("c1")).unwrap().clone();
    let read = goal(&s);
    let said = take(&mut s, 3, &TopicGoalChange::Show).text;
    let words = format!(
        "active at revision {}, last changed by #Alpha",
        read.revision
    );
    assert!(said.contains(&words) && said.contains("ship it"), "{said}");
    assert_eq!(goal(&s), read, "read, and it changed");
    assert_eq!(
        take(&mut s, 4, &TopicGoalChange::Pause).state,
        ReportState::Done
    );
    let before = goal(&s);
    let said = take(&mut s, 5, &at(read.revision, set("another")));
    assert_eq!(said.state, ReportState::Declined);
    assert!(said.text.contains("not at revision"), "{}", said.text);
    assert_eq!(goal(&s), before);
    let resumed = take(&mut s, 6, &at(before.revision, TopicGoalChange::Resume));
    assert_eq!(resumed.state, ReportState::Done);
    assert_eq!(goal(&s).status, GoalStatus::Active);
}

/// What a peer wrote reaches the conversation as evidence: no goal of another
/// one is changed on it, nor in a later turn; on the person's word it is.
#[test]
fn a_peers_message_in_a_heartbeat_changes_no_goal() {
    let mut s = sim(CoreConfig {
        outside_consult: true,
        ..config()
    });
    let sid = s.conversation("c1", "alpha");
    let change = || ControllerOp::TopicGoal {
        to: c("c9"),
        change: TopicGoalChange::Pause,
    };
    let refused = ControllerReply::Refused {
        reason: ControllerRefusal::NoAuthority,
    };
    let batch = |s: &mut Sim, name: &str| {
        s.say_as(
            "c1",
            "a batch",
            Surface::Internal,
            InputKind::Text,
            Author::Module { name: name.into() },
            Audience::Everyone,
        )
    };
    for (name, allowed) in [
        ("heartbeat", true),
        (PEER_MESSAGES, false),
        ("heartbeat", false),
    ] {
        batch(&mut s, name);
        let (turn, _) = s.start(&sid);
        let reply = call(&mut s, &sid, &turn, change());
        assert_eq!(reply != refused, allowed, "{name}: {reply:?}");
        // Nor by whoever it asks.
        call(&mut s, &sid, &turn, consult("c7"));
        let asked = s.obs().consultations.last().unwrap().words();
        assert_eq!(asked == Some(WordsOf::Another), !allowed, "{name}");
        s.complete(&sid, &turn, "seen");
    }
    s.say("c1", "pause it");
    let (turn, _) = s.start(&sid);
    assert_ne!(call(&mut s, &sid, &turn, change()), refused);
}

fn hand(to: &str, message: Option<&OriginalId>) -> ControllerOp {
    ControllerOp::HandOver {
        to: c(to),
        message: message.map(|m| m.0.clone()),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Shared,
        project: None,
    }
}

/// A message goes on only as the one meant: the only one of the person's in
/// the turn, or the one named; once to each conversation, with what it
/// replies to.
#[test]
fn a_message_is_handed_over_by_its_name_and_once() {
    let mut s = sim(CoreConfig {
        outside_consult: true,
        open_requests_limit: 2,
        ..config()
    });
    let refused = ControllerReply::Refused {
        reason: ControllerRefusal::InvalidArguments,
    };
    let sid = s.conversation("c1", "alpha");
    let first = s.say("c1", "look at the accounts");
    let (turn, _) = s.start(&sid);
    let sent = |s: &mut Sim, to: &str, message: Option<&OriginalId>, turn: &TurnId| {
        let before = s.obs().consultations.len();
        let reply = call(s, &sid, turn, hand(to, message));
        (reply, s.obs().consultations.len() - before)
    };
    let second = s.say_as(
        "c1",
        "Beta, repair the pump",
        Surface::Telegram,
        InputKind::QuotedReply {
            quoted: "it leaks\nsince May".into(),
        },
        common::human(),
        Audience::Everyone,
    );
    // Its steer is on the way: the harness may have read it already.
    let (reply, asked) = sent(&mut s, "beta", None, &turn);
    let ControllerReply::WhichMessage { messages } = reply else {
        panic!("not asked which: {reply:?}")
    };
    let listed: Vec<_> = messages.iter().map(|m| (&m.id, &m.begins[..])).collect();
    assert_eq!(
        listed,
        [
            (&first.0, "look at the accounts"),
            (&second.0, "Beta, repair the pump")
        ]
    );
    assert_eq!(asked, 0);
    let unknown = OriginalId::new("o-none");
    let (reply, asked) = sent(&mut s, "beta", Some(&unknown), &turn);
    assert!(matches!(reply, ControllerReply::WhichMessage { .. }) && asked == 0);
    let (reply, asked) = sent(&mut s, "beta", Some(&second), &turn);
    let ControllerReply::Ok { note: Some(n), .. } = reply else {
        panic!("not handed over: {reply:?}")
    };
    assert!(
        n.contains("beta") && n.contains("«Beta, repair the pump»"),
        "{n}"
    );
    assert_eq!(asked, 1);
    let all = s.obs().consultations;
    assert_eq!(all[0].original.as_ref(), Some(&second));
    assert!(
        all[0].question.ends_with(
            "word for word]\nBeta, repair the pump\n\n[It replies to this, quoted here and not written in it]\n> it leaks\n> since May"
        ),
        "{}",
        all[0].question
    );
    // Again: nothing goes, and it says so. Another conversation gets it too,
    // and one over the bound waits and is not sent twice either.
    for (to, one, goes, says) in [
        ("#Beta", &second, 0, "Nothing was sent"),
        ("beta", &first, 1, "«look at the accounts»"),
        ("gamma", &second, 1, "NOT delivered yet"),
        ("gamma", &second, 0, "already waits to go to"),
    ] {
        let (reply, asked) = sent(&mut s, to, Some(one), &turn);
        let ControllerReply::Ok { note: Some(n), .. } = reply else {
            panic!("{to}: {reply:?}")
        };
        assert!(n.contains(says) && asked == goes, "{to}: {n} {asked}");
    }
    let blank = ControllerOp::Consult {
        to: c("delta"),
        question: " ".into(),
        scope: ConsultScope::Conversation,
        visibility: Visibility::Shared,
        project: None,
    };
    assert_eq!(call(&mut s, &sid, &turn, blank), refused);
}

/// Of a turn that nobody of the person's wrote in, nothing is handed over;
/// the message its answer was asked for goes only by its name.
#[test]
fn an_answer_hands_over_nothing_by_itself() {
    let mut s = sim(CoreConfig {
        outside_consult: true,
        ..config()
    });
    let sid = s.conversation("c1", "alpha");
    let other = s.conversation("beta", "alpha");
    let t = s.t();
    s.core.set_reachable(t, &c("c1"), vec![c("beta")]).unwrap();
    let plan = s.say("c1", "for Beta only: my plan");
    let (turn, _) = s.start(&sid);
    call(&mut s, &sid, &turn, hand("beta", None));
    s.complete(&sid, &turn, "asked");
    s.serve(&other, "it is good");
    let (turn, _) = s.start(&sid);
    let ControllerReply::WhichMessage { messages } = call(&mut s, &sid, &turn, hand("gamma", None))
    else {
        panic!("handed over by itself")
    };
    assert_eq!(messages.len(), 1);
    assert!(messages[0].earlier && messages[0].id == plan.0);
    assert_eq!(s.obs().consultations.len(), 1);
    s.complete(&sid, &turn, "seen");
    s.module("c1", "a batch");
    let (turn, _) = s.start(&sid);
    assert_eq!(
        call(&mut s, &sid, &turn, hand("gamma", Some(&plan))),
        ControllerReply::Refused {
            reason: ControllerRefusal::InvalidArguments
        }
    );
}

/// What cannot be handed over says why, and what to do instead.
#[test]
fn a_message_that_cannot_go_says_why() {
    for (text, audience, why) in [
        (
            "between us",
            Audience::Human {
                id: daimon_core::ids::HumanId::new("100"),
            },
            ControllerRefusal::PrivateMessage,
        ),
        (" ", Audience::Everyone, ControllerRefusal::NoText),
    ] {
        let mut s = sim(CoreConfig {
            outside_consult: true,
            ..config()
        });
        let sid = s.conversation("c1", "alpha");
        s.say_as(
            "c1",
            text,
            Surface::Telegram,
            InputKind::File,
            common::human(),
            audience,
        );
        let (turn, _) = s.start(&sid);
        let reply = call(&mut s, &sid, &turn, hand("beta", None));
        assert_eq!(reply, ControllerReply::Refused { reason: why });
    }
}
