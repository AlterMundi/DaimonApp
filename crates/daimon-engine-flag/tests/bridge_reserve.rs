//! A bridge reservation (#1823 review r3): the Gateway's heartbeat, producing
//! for a conversation the new core owns, is granted only at the owner revision
//! it expects.

use daimon_engine_flag::{ConversationKey, Engine, FlagStore};

#[test]
fn a_bridge_reservation_needs_the_expected_owner() {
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
        s.bridge_reserve(&k, Engine::Gateway, revision + 1, 2)
            .unwrap(),
        None
    );
    let id = s
        .bridge_reserve(&k, Engine::Gateway, revision, 2)
        .unwrap()
        .expect("granted");
    assert_eq!(s.admissions_of(&k, Engine::Gateway).unwrap(), 1);
    s.release_direct(id).unwrap();
    assert_eq!(s.admissions_of(&k, Engine::Gateway).unwrap(), 0);
}

#[test]
fn a_restart_of_the_producer_releases_its_reservations() {
    let mut s = FlagStore::memory().expect("store");
    let k = ConversationKey::new("1:8");
    s.assign(&k, Engine::New, 1).expect("assign");
    let revision = s.owner(&k).expect("owner").revision;
    s.bridge_reserve(&k, Engine::Gateway, revision, 2)
        .unwrap()
        .expect("granted");
    s.release_engine_admissions(Engine::Gateway).unwrap();
    assert_eq!(s.admissions_of(&k, Engine::Gateway).unwrap(), 0);
}
