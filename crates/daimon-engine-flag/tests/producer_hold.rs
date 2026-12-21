//! Producer holds (#1823 P3): the new core's attention starts only on a
//! machine-checked proof that the old producer is held *and drained* for
//! the same conversation, generation and source binding, at the owner
//! revision it serves; and the held producer cannot be released while that
//! attention is active.

use daimon_engine_flag::{ConversationKey, Engine, FlagStore, TakeRefusal, WriterEvidence};

const BINDING: &str = "attention:1:8";

fn store() -> (FlagStore, ConversationKey, u64) {
    let mut s = FlagStore::memory().expect("store");
    let k = ConversationKey::new("1:8");
    s.assign(&k, Engine::New, 1).expect("assign");
    let revision = s.owner(&k).expect("owner").revision;
    (s, k, revision)
}

fn moved_back(s: &mut FlagStore, k: &ConversationKey, t: u64) {
    let h = s.begin(k, Engine::Old, t, 60_000).expect("begin");
    s.at_rest(&h.id, t).expect("at rest");
    s.writer_yielded(&h.id, Some(WriterEvidence::NotDeclared), t)
        .expect("writer");
    s.exported(&h.id, "digest", t).expect("exported");
    s.positioned(&h.id, t).expect("positioned");
    s.imported(&h.id, t).expect("imported");
    s.verified(&h.id, true, t).expect("verified");
    s.flip(&h.id, t).expect("flip");
    s.release(&h.id, t).expect("release");
}

#[test]
fn a_take_checks_every_condition_of_the_proof() {
    let (mut s, k, rev) = store();
    let take = |s: &mut FlagStore, generation, binding: &str, revision| {
        s.take_hold(
            &k,
            Engine::Old,
            (generation, binding),
            (Engine::New, revision),
            10,
        )
        .expect("store")
    };
    assert_eq!(take(&mut s, 1, BINDING, rev), Err(TakeRefusal::NotHeld));
    let a = s
        .bridge_reserve(&k, Engine::Old, rev, 1)
        .expect("store")
        .expect("granted");
    s.publish_hold(&k, Engine::Old, 1, BINDING, 2)
        .expect("publish");
    assert_eq!(
        take(&mut s, 2, BINDING, rev),
        Err(TakeRefusal::Generation { published: 1 })
    );
    assert_eq!(
        take(&mut s, 1, "other", rev),
        Err(TakeRefusal::Binding {
            published: BINDING.into()
        })
    );
    assert_eq!(
        take(&mut s, 1, BINDING, rev + 1),
        Err(TakeRefusal::NotOwner)
    );
    // Held, but not drained: an admission of the old producer reserved
    // before the hold was published is still in flight.
    assert_eq!(
        take(&mut s, 1, BINDING, rev),
        Err(TakeRefusal::Draining { admissions: 1 })
    );
    s.release_direct(a).expect("release");
    let hold = take(&mut s, 1, BINDING, rev).expect("taken");
    assert_eq!(hold.taken, Some((Engine::New, rev)));
    // A restart takes it again, the same take.
    let again = take(&mut s, 1, BINDING, rev).expect("taken again");
    assert_eq!(again.taken_at, hold.taken_at);
}

#[test]
fn a_released_hold_or_a_handover_in_progress_is_no_proof() {
    let (mut s, k, rev) = store();
    s.publish_hold(&k, Engine::Old, 1, BINDING, 2)
        .expect("publish");
    let h = s.begin(&k, Engine::Old, 3, 60_000).expect("begin");
    assert_eq!(
        s.take_hold(&k, Engine::Old, (1, BINDING), (Engine::New, rev), 4)
            .expect("store"),
        Err(TakeRefusal::HandoverInProgress)
    );
    s.abort(&h.id, "test", 5).expect("abort");
    s.release_hold(&k, Engine::Old, 1, 6).expect("release");
    assert_eq!(
        s.take_hold(&k, Engine::Old, (1, BINDING), (Engine::New, rev), 7)
            .expect("store"),
        Err(TakeRefusal::Released)
    );
}

#[test]
fn a_taken_hold_cannot_be_released_until_it_is_given_back_or_the_owner_moves() {
    let (mut s, k, rev) = store();
    s.publish_hold(&k, Engine::Old, 1, BINDING, 2)
        .expect("publish");
    s.take_hold(&k, Engine::Old, (1, BINDING), (Engine::New, rev), 3)
        .expect("store")
        .expect("taken");
    // Mutually exclusive with the producer's release, and with a new hold
    // generation that would clear the take.
    assert!(s.release_hold(&k, Engine::Old, 1, 4).is_err());
    assert!(s.publish_hold(&k, Engine::Old, 2, BINDING, 4).is_err());
    assert!(
        s.hold(&k, Engine::Old)
            .expect("store")
            .expect("hold")
            .held()
    );
    // Only the taker at its revision gives it back.
    assert!(
        s.give_back_hold(&k, Engine::Old, (Engine::New, rev + 1))
            .is_err()
    );
    s.give_back_hold(&k, Engine::Old, (Engine::New, rev))
        .expect("given back");
    s.release_hold(&k, Engine::Old, 1, 5).expect("released");

    // Taken again under a new generation, then the conversation moves back
    // to the old engine: the take no longer binds, so the release is
    // accepted.
    s.publish_hold(&k, Engine::Old, 2, BINDING, 6)
        .expect("publish");
    s.take_hold(&k, Engine::Old, (2, BINDING), (Engine::New, rev), 7)
        .expect("store")
        .expect("taken");
    moved_back(&mut s, &k, 8);
    s.release_hold(&k, Engine::Old, 2, 9)
        .expect("released after the move");
}

#[test]
fn generations_only_grow() {
    let (mut s, k, _) = store();
    s.publish_hold(&k, Engine::Old, 3, BINDING, 1)
        .expect("publish");
    assert!(s.publish_hold(&k, Engine::Old, 3, BINDING, 2).is_err());
    assert!(s.publish_hold(&k, Engine::Old, 2, BINDING, 2).is_err());
    assert_eq!(
        s.publish_hold(&k, Engine::Old, 4, BINDING, 3)
            .expect("publish")
            .generation,
        4
    );
}

/// Review #1857 §4: the take proves a drain at one instant; from the hold's
/// publication through its release the held producer gets no new bridge
/// reservation, so nothing of it starts after that drain (before the take,
/// while taken, or after it was given back and before the release).
#[test]
fn a_held_producer_reserves_nothing_until_released() {
    let (mut s, k, rev) = store();
    // Not held: the old producer may reserve (and release) as before.
    let r = s
        .bridge_reserve(&k, Engine::Old, rev, 1)
        .expect("store")
        .expect("reserved");
    s.release_direct(r).expect("released");
    s.publish_hold(&k, Engine::Old, 1, BINDING, 2)
        .expect("publish");
    assert_eq!(
        s.bridge_reserve(&k, Engine::Old, rev, 3).expect("store"),
        None
    );
    s.take_hold(&k, Engine::Old, (1, BINDING), (Engine::New, rev), 4)
        .expect("store")
        .expect("taken");
    assert_eq!(
        s.bridge_reserve(&k, Engine::Old, rev, 5).expect("store"),
        None
    );
    s.give_back_hold(&k, Engine::Old, (Engine::New, rev))
        .expect("given back");
    assert_eq!(
        s.bridge_reserve(&k, Engine::Old, rev, 6).expect("store"),
        None
    );
    s.release_hold(&k, Engine::Old, 1, 7).expect("released");
    assert!(
        s.bridge_reserve(&k, Engine::Old, rev, 8)
            .expect("store")
            .is_some()
    );
}
