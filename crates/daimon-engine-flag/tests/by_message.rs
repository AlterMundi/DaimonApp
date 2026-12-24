//! A conversation that moves at its next message: who may, who takes the
//! message, and that one move holds the others.

use daimon_engine_flag::{Admission, ConversationKey, Engine, EntryPoint, FlagStore, IngressKind};
use serde_json::json;

fn say(s: &mut FlagStore, key: &ConversationKey, dedup: &str, at: u64) -> Admission {
    s.admit(
        key,
        Engine::Old,
        EntryPoint::Telegram,
        IngressKind::Human,
        dedup,
        &json!({"text": "private words"}),
        at,
    )
    .unwrap()
}

#[test]
fn only_one_with_leave_and_at_rest_moves_and_one_move_holds_the_others() {
    let mut s = FlagStore::memory().unwrap();
    let [a, b, busy] = [7, 8, 9].map(|t| ConversationKey::topic(100, t));
    assert!(s.begin_by_message(&a, 1, 100).unwrap().is_none());

    let Admission::Direct { id, .. } = say(&mut s, &busy, "tg:1", 1) else {
        panic!("the old engine takes it");
    };
    s.may_move(&[a.clone(), b.clone(), busy.clone()], 50)
        .unwrap();
    assert!(s.moves_now(&a, 49).unwrap() && !s.moves_now(&a, 50).unwrap());
    assert!(s.begin_by_message(&a, 50, 100).unwrap().is_none(), "over");
    assert!(
        s.begin_by_message(&busy, 2, 100).unwrap().is_none(),
        "not at rest"
    );
    s.release_direct(id).unwrap();

    let h = s.begin_by_message(&a, 3, 100).unwrap().unwrap();
    assert!(matches!(
        say(&mut s, &a, "tg:2", 3),
        Admission::Journaled { .. }
    ));
    assert!(!s.moves_now(&b, 3).unwrap());
    assert!(
        s.begin_by_message(&b, 4, 100).unwrap().is_none(),
        "one at a time"
    );
    assert!(s.at_rest(&h.id, 4).is_ok());
    assert_eq!(s.moves_by_message().unwrap()[0]["state"], "at_rest");

    // Nobody goes on with it: the old engine takes the message, once.
    assert!(s.claim(Engine::Old, 50, 10).unwrap().is_empty());
    let taken = s.claim(Engine::Old, 200, 10).unwrap();
    assert_eq!(
        taken.iter().map(|e| e.dedup.as_str()).collect::<Vec<_>>(),
        ["tg:2"]
    );
    s.ack(Engine::Old, taken[0].seq).unwrap();
    assert!(s.claim(Engine::New, 201, 10).unwrap().is_empty());
    let [m] = &s.moves_by_message().unwrap()[..] else {
        panic!("one move");
    };
    assert_eq!(
        (&m["state"], &m["reason"]),
        (&json!("aborted"), &json!("lease expired"))
    );
    assert!(!m.to_string().contains("private"));

    // One begun by hand is no move of a message; and leave is taken back whole.
    s.may_move(std::slice::from_ref(&a), 900).unwrap();
    s.may_move(&[], 900).unwrap();
    assert!(!s.moves_now(&a, 300).unwrap());
    s.begin(&a, Engine::New, 300, 10).unwrap();
    assert!(s.moves_by_message().unwrap().is_empty());
}
