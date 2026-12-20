//! #1778: a conversation asks the core to create a topic on its surface,
//! with no human original behind the call. The creation is recorded at once
//! and is idempotent by call; its writer marks it before posting it, and a
//! post whose answer was lost is never repeated, even across a restart.
//! However it ends, the conversation is told once.

mod common;

use common::{Sim, c, caps, config};
use daimon_core::Store;
use daimon_core::contract::{
    AdapterEvent, ControllerOp, ControllerRefusal, ControllerReply, Request,
};
use daimon_core::ids::{RequestId, SessionId, TopicCreationId, TurnId};
use daimon_core::model::{Author, Surface, TopicCreationState};

fn create(s: &mut Sim, sid: &SessionId, turn: &TurnId, call: &str, name: &str) -> ControllerReply {
    s.event(
        sid,
        AdapterEvent::ControllerCall {
            call: RequestId::new(call),
            turn: Some(turn.clone()),
            op: ControllerOp::CreateTopic { name: name.into() },
        },
    );
    match s.take_request(sid, |r| matches!(r, Request::Controller { .. })) {
        Some(Request::Controller { reply, .. }) => reply,
        other => panic!("no controller reply: {other:?}"),
    }
}

fn id(reply: &ControllerReply) -> TopicCreationId {
    match reply {
        ControllerReply::Ok { topic: Some(t), .. } => t.clone(),
        other => panic!("no creation: {other:?}"),
    }
}

fn state(s: &Sim, id: &TopicCreationId) -> TopicCreationState {
    s.core
        .topic_creations()
        .into_iter()
        .find(|t| &t.id == id)
        .map(|t| t.state)
        .expect("the creation")
}

/// The core's messages to the conversation about its topics.
fn told(s: &Sim) -> Vec<String> {
    s.obs()
        .originals
        .into_iter()
        .filter(|o| matches!(o.author, Author::Core))
        .map(|o| o.text)
        .collect()
}

/// A turn that serves no human original (a session request) creates a topic.
#[test]
fn created_without_a_human_original_and_told_once() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "hello");
    s.serve(&sid, "hi");
    s.session_request("c1", "open a room for the sabios");
    let (turn, _) = s.start(&sid);
    let first = id(&create(&mut s, &sid, &turn, "k1", "SabioAstra"));
    // The same call again is the same creation.
    assert_eq!(id(&create(&mut s, &sid, &turn, "k1", "SabioAstra")), first);
    assert_eq!(s.core.topic_creations().len(), 1);
    let pending = s.core.pending_topic_creations(Surface::Telegram);
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].name, "SabioAstra");
    let t = s.t();
    s.core.topic_creating(t, &first).unwrap();
    assert_eq!(s.core.pending_topic_creations(Surface::Telegram).len(), 0);
    // Posting twice is refused: it is marked once.
    let t = s.t();
    assert!(s.core.topic_creating(t, &first).is_err());
    let t = s.t();
    s.core.topic_created(t, &first, "777".into()).unwrap();
    assert!(
        matches!(state(&s, &first), TopicCreationState::Created { ref thread, .. } if thread == "777")
    );
    let msgs = told(&s);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(
        msgs[0].contains("c1") || msgs[0].contains("777"),
        "{msgs:?}"
    );
    // A terminal creation takes no further step.
    let t = s.t();
    assert!(s.core.topic_failed(t, &first, "late".into()).is_err());
    assert_eq!(told(&s).len(), 1);
}

#[test]
fn a_bad_name_is_refused() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "make rooms");
    let (turn, _) = s.start(&sid);
    for (k, name) in [
        ("a", ""),
        ("b", "   "),
        ("c", &"x".repeat(129)),
        ("d", "line\nbreak"),
    ] {
        assert_eq!(
            create(&mut s, &sid, &turn, k, name),
            ControllerReply::Refused {
                reason: ControllerRefusal::InvalidArguments
            },
            "{name:?}"
        );
    }
    assert_eq!(s.core.topic_creations().len(), 0);
    assert!(matches!(
        create(&mut s, &sid, &turn, "e", &"y".repeat(128)),
        ControllerReply::Ok { .. }
    ));
}

/// Known not sent (a rate limit) is asked again; a refusal is told.
#[test]
fn unsent_goes_back_and_a_refusal_is_told() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "make a room");
    let (turn, _) = s.start(&sid);
    let tc = id(&create(&mut s, &sid, &turn, "k", "Room"));
    let t = s.t();
    s.core.topic_creating(t, &tc).unwrap();
    let t = s.t();
    s.core.topic_unsent(t, &tc).unwrap();
    assert_eq!(state(&s, &tc), TopicCreationState::Requested);
    assert_eq!(told(&s).len(), 0);
    let t = s.t();
    s.core.topic_creating(t, &tc).unwrap();
    let t = s.t();
    s.core
        .topic_failed(t, &tc, "Bad Request: not enough rights".into())
        .unwrap();
    let msgs = told(&s);
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].contains("not enough rights"), "{msgs:?}");
}

/// A creation posted by an earlier process with no answer is uncertain at
/// open: never posted again, and told.
#[test]
fn a_restart_never_posts_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let tc = {
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "make a room");
        let (turn, _) = s.start(&sid);
        let tc = id(&create(&mut s, &sid, &turn, "k", "Room"));
        let t = s.t();
        s.core.topic_creating(t, &tc).unwrap();
        tc
    };
    let s = Sim::reopen(&path, config(), caps(), 50_000);
    assert!(matches!(
        state(&s, &tc),
        TopicCreationState::Uncertain { .. }
    ));
    assert_eq!(s.core.pending_topic_creations(Surface::Telegram).len(), 0);
    let msgs = told(&s);
    assert_eq!(msgs.len(), 1);
    assert!(msgs[0].contains("not known"), "{msgs:?}");
    assert!(s.core.indexes_consistent());
    let _ = c("c1");
}

/// Review of #1779, finding 1: a conversation whose turn serves only an
/// inside request (no human has written yet) still creates its topic on its
/// own configured surface, so the surface's writer posts it.
#[test]
fn created_on_the_configured_surface_with_no_human_message() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.session_request("c1", "open a room for the sabios");
    let (turn, _) = s.start(&sid);
    let tc = id(&create(&mut s, &sid, &turn, "k1", "SabioAstra"));
    let pending = s.core.pending_topic_creations(Surface::Telegram);
    assert_eq!(pending.len(), 1, "{:?}", s.core.topic_creations());
    assert_eq!(pending[0].id, tc);
}

/// Review of #1779, finding 2: a Stop before the writer posts withdraws the
/// creation in the stop's own write: it is never posted, and told once.
#[test]
fn a_stop_before_posting_withdraws_it() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "make a room");
    let (turn, _) = s.start(&sid);
    let tc = id(&create(&mut s, &sid, &turn, "k", "Room"));
    assert_eq!(s.core.pending_topic_creations(Surface::Telegram).len(), 1);
    let t = s.t();
    s.core
        .stop(
            t,
            &c("c1"),
            &Author::Human {
                id: daimon_core::ids::HumanId::new("100"),
            },
        )
        .unwrap();
    assert_eq!(s.core.pending_topic_creations(Surface::Telegram).len(), 0);
    let t = s.t();
    assert!(s.core.topic_creating(t, &tc).is_err());
    assert!(matches!(state(&s, &tc), TopicCreationState::Failed { .. }));
    let msgs = told(&s);
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].contains("stopped"), "{msgs:?}");
}

fn human() -> Author {
    Author::Human {
        id: daimon_core::ids::HumanId::new("100"),
    }
}

/// Review of #1779, round 2: the creation is being posted; a Stop comes;
/// Telegram answers 429 (the writer reports it unsent); a Resume comes. It
/// is withdrawn and told, never asked again: the Stop reaches an attempt
/// in flight whose later answer proves it was never posted. Also across a
/// restart of the core between the Stop and the answer.
#[test]
fn a_stop_reaches_a_creation_in_flight_that_proves_unsent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "make a room");
    let (turn, _) = s.start(&sid);
    let tc = id(&create(&mut s, &sid, &turn, "k", "Room"));
    let t = s.t();
    s.core.topic_creating(t, &tc).unwrap();
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    // Still in flight: the Stop does not decide what the surface did.
    assert!(matches!(
        state(&s, &tc),
        TopicCreationState::Creating { .. }
    ));
    s.drain();
    s.exit(&sid);
    s.boot(&sid);
    let t = s.t();
    s.core.resume(t, &c("c1")).unwrap();
    let t = s.t();
    s.core.topic_unsent(t, &tc).unwrap();
    assert!(
        matches!(state(&s, &tc), TopicCreationState::Failed { ref reason } if reason.contains("stopped")),
        "{:?}",
        state(&s, &tc)
    );
    assert_eq!(s.core.pending_topic_creations(Surface::Telegram).len(), 0);
    let msgs: Vec<_> = told(&s)
        .into_iter()
        .filter(|m| m.contains("Room"))
        .collect();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert!(msgs[0].contains("not created"), "{msgs:?}");
    // The mark survives a reopen of the store (a later creation of the same
    // conversation, posted after the Resume, is asked again as before).
    s.say("c1", "another room");
    let (turn, _) = s.start(&sid);
    let tc2 = id(&create(&mut s, &sid, &turn, "k2", "Room 2"));
    let t = s.t();
    s.core.topic_creating(t, &tc2).unwrap();
    let t = s.t();
    s.core.topic_unsent(t, &tc2).unwrap();
    assert_eq!(state(&s, &tc2), TopicCreationState::Requested);
    let now = s.now + 10;
    drop(s);
    let s = Sim::reopen(&path, config(), caps(), now);
    assert!(matches!(state(&s, &tc), TopicCreationState::Failed { .. }));
    assert_eq!(state(&s, &tc2), TopicCreationState::Requested);
}

/// Round 2: a Stop during the post keeps a confirmed post confirmed and a
/// lost answer uncertain, as before.
#[test]
fn a_stop_during_the_post_keeps_confirmed_and_uncertain_outcomes() {
    let mut s = Sim::new();
    let sid = s.conversation("c1", "alpha");
    s.say("c1", "make a room");
    let (turn, _) = s.start(&sid);
    let made = id(&create(&mut s, &sid, &turn, "k1", "Made"));
    let lost = id(&create(&mut s, &sid, &turn, "k2", "Lost"));
    for tc in [&made, &lost] {
        let t = s.t();
        s.core.topic_creating(t, tc).unwrap();
    }
    let t = s.t();
    s.core.stop(t, &c("c1"), &human()).unwrap();
    let t = s.t();
    s.core.topic_posted(t, &made, "77".into()).unwrap();
    let t = s.t();
    s.core.topic_created(t, &made, "77".into()).unwrap();
    let t = s.t();
    s.core.topic_unacknowledged(t, &lost).unwrap();
    assert!(matches!(
        state(&s, &made),
        TopicCreationState::Created { ref thread, .. } if thread == "77"
    ));
    assert!(matches!(
        state(&s, &lost),
        TopicCreationState::Uncertain { .. }
    ));
}

/// Review of #1779, finding 3: the surface created the topic and the record
/// of its owner failed. It stays created with its thread (never "not
/// created", never posted again, even across a restart); only the record
/// is retried, and when it succeeds the conversation is told the same
/// thread.
#[test]
fn a_failed_owner_record_keeps_the_created_topic() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let tc = {
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("c1", "alpha");
        s.say("c1", "make a room");
        let (turn, _) = s.start(&sid);
        let tc = id(&create(&mut s, &sid, &turn, "k", "Room"));
        let t = s.t();
        s.core.topic_creating(t, &tc).unwrap();
        let t = s.t();
        s.core.topic_posted(t, &tc, "501".into()).unwrap();
        let t = s.t();
        s.core
            .topic_assign_failed(t, &tc, "conflict on 100:501".into())
            .unwrap();
        // Created: the surface's refusal or a lost answer cannot apply now.
        let t = s.t();
        assert!(s.core.topic_failed(t, &tc, "late".into()).is_err());
        let t = s.t();
        assert!(s.core.topic_unacknowledged(t, &tc).is_err());
        let msgs = told(&s);
        assert_eq!(msgs.len(), 1, "{msgs:?}");
        assert!(
            msgs[0].contains("501") && msgs[0].contains("retried"),
            "{msgs:?}"
        );
        // A second failure is not told again.
        let t = s.t();
        s.core
            .topic_assign_failed(t, &tc, "conflict again".into())
            .unwrap();
        assert_eq!(told(&s).len(), 1);
        tc
    };
    let mut s = Sim::reopen(&path, config(), caps(), 50_000);
    assert!(matches!(
        state(&s, &tc),
        TopicCreationState::Posted { ref thread, assign_error: Some(_), .. } if thread == "501"
    ));
    assert_eq!(s.core.pending_topic_creations(Surface::Telegram).len(), 0);
    let retry = s.core.pending_topic_assignments(Surface::Telegram);
    assert_eq!(retry.len(), 1);
    // A different thread is not this creation.
    let t = s.t();
    assert!(s.core.topic_created(t, &tc, "502".into()).is_err());
    let t = s.t();
    s.core.topic_created(t, &tc, "501".into()).unwrap();
    assert!(
        matches!(state(&s, &tc), TopicCreationState::Created { ref thread, .. } if thread == "501")
    );
    assert_eq!(s.core.pending_topic_assignments(Surface::Telegram).len(), 0);
    let msgs = told(&s);
    assert_eq!(msgs.len(), 2, "{msgs:?}");
    assert!(msgs[1].contains("was created: conversation"), "{msgs:?}");
    assert!(s.core.indexes_consistent());
}
