//! A bridge reservation (#1823 review r3): the old engine's heartbeat,
//! producing for a conversation the new core owns, holds rest while it
//! places a batch, and is granted only at the owner revision it expects
//! with no handover in progress.

use daimon_engine_flag::{ConversationKey, Engine, FlagStore};

#[test]
fn a_bridge_reservation_holds_rest_and_needs_the_expected_owner() {
    let mut s = FlagStore::memory().expect("store");
    let k = ConversationKey::new("1:8");
    s.assign(&k, Engine::New, 1).expect("assign");
    let revision = s.owner(&k).expect("owner").revision;
    // The owner itself is not bridged; a stale revision is refused.
    assert_eq!(
        s.bridge_reserve(&k, Engine::New, revision, 2).unwrap(),
        None
    );
    assert_eq!(
        s.bridge_reserve(&k, Engine::Old, revision + 1, 2).unwrap(),
        None
    );
    let id = s
        .bridge_reserve(&k, Engine::Old, revision, 2)
        .unwrap()
        .expect("granted");
    assert_eq!(s.admissions_of(&k, Engine::Old).unwrap(), 1);
    let h = s.begin(&k, Engine::Old, 3, 60_000).expect("begin");
    assert!(
        s.at_rest(&h.id, 3).is_err(),
        "rest waits for the reservation"
    );
    // No new reservation while a handover is in progress.
    assert_eq!(
        s.bridge_reserve(&k, Engine::Old, revision, 3).unwrap(),
        None
    );
    s.release_direct(id).unwrap();
    assert_eq!(s.admissions_of(&k, Engine::Old).unwrap(), 0);
    s.at_rest(&h.id, 4).expect("at rest once released");
}

#[test]
fn a_restart_of_the_producer_releases_its_reservations() {
    let mut s = FlagStore::memory().expect("store");
    let k = ConversationKey::new("1:8");
    s.assign(&k, Engine::New, 1).expect("assign");
    let revision = s.owner(&k).expect("owner").revision;
    s.bridge_reserve(&k, Engine::Old, revision, 2)
        .unwrap()
        .expect("granted");
    s.release_engine_admissions(Engine::Old).unwrap();
    assert_eq!(s.admissions_of(&k, Engine::Old).unwrap(), 0);
}
