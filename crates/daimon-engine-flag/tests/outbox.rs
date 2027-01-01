//! The outbox of a client of the Gateway (#1787): what is owed is shown once
//! or is uncertain, and what is not owed is only ever the latest.

use daimon_client::delivery::{Failed, Outcome};
use daimon_engine_flag::{ConversationKey, FlagError, FlagStore, OutItem, OutState};
use serde_json::json;

type Done = Result<(), FlagError>;

const RUN: &str = "run-1";

fn topic(n: i64) -> ConversationKey {
    ConversationKey::topic(100, n)
}

fn owed(n: i64, id: &str) -> OutItem {
    OutItem {
        conversation: topic(n),
        id: id.into(),
        client: "telegram".into(),
        kind: "message".into(),
        place: format!("100:{n}"),
        slot: None,
        expires_at: None,
        document: json!({"text": id}),
    }
}

fn latest(n: i64, id: &str, slot: &str, expires_at: Option<u64>) -> OutItem {
    OutItem {
        kind: "stage".into(),
        slot: Some(slot.into()),
        expires_at,
        ..owed(n, id)
    }
}

fn store() -> Result<FlagStore, FlagError> {
    let mut s = FlagStore::memory()?;
    s.out_client("telegram", RUN, &["message", "stage"], 1)?;
    Ok(s)
}

/// What the client has in hand when nothing it was given was lost.
fn all() -> Vec<(ConversationKey, String)> {
    let ids = ["a", "b", "c", "t1", "s1", "s3", "waits", "typing", "s"];
    let of = |n| ids.iter().map(move |id| (topic(n), (*id).to_owned()));
    (1..4).flat_map(of).collect()
}

fn next(s: &mut FlagStore, now: u64) -> Result<Option<String>, FlagError> {
    Ok(s.next_out("telegram", RUN, &all(), now)?.map(|i| i.id))
}

fn shown(s: &mut FlagStore, n: i64, id: &str) -> Result<bool, FlagError> {
    let result = Outcome::Published {
        receipt: "9".into(),
    };
    s.out_receipt("telegram", RUN, (&topic(n), id), &result, 5)
}

#[test]
fn a_conversation_goes_one_at_a_time_and_does_not_hold_another() -> Done {
    let mut s = store()?;
    for item in [owed(1, "a"), owed(1, "b"), owed(2, "c")] {
        s.put_out(&item, 2)?;
    }
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("a"));
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("c"));
    assert_eq!(next(&mut s, 3)?, None, "b waits for a");
    assert_eq!(
        s.out_untaken_since("telegram")?,
        None,
        "b only waits its turn"
    );
    assert!(shown(&mut s, 1, "a")?);
    assert_eq!(s.out_untaken_since("telegram")?, Some(2));
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("b"));
    Ok(())
}

#[test]
fn the_same_item_is_put_once_and_other_content_is_refused() -> Done {
    let mut s = store()?;
    s.put_out(&owed(1, "a"), 2)?;
    s.put_out(&owed(1, "a"), 3)?;
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("a"));
    s.put_out(&owed(1, "a"), 4)?;
    assert_eq!(s.out_state(&topic(1), "a")?, Some(OutState::Taken));
    assert!(shown(&mut s, 1, "a")?);
    s.put_out(&owed(1, "a"), 5)?;
    assert_eq!(next(&mut s, 6)?, None, "already shown");
    let mut other = owed(1, "a");
    other.document = json!({"text": "another"});
    assert!(matches!(
        s.put_out(&other, 6),
        Err(FlagError::DeliveryConflict(..))
    ));
    Ok(())
}

#[test]
fn one_known_not_shown_goes_again_only_when_it_is_put_again() -> Done {
    let mut s = store()?;
    s.put_out(&owed(1, "a"), 2)?;
    next(&mut s, 3)?;
    let failed = Outcome::Failed {
        failure: Failed::Later,
        reason: "too many requests".into(),
        retry_after_ms: Some(3_000),
    };
    assert!(s.out_receipt("telegram", RUN, (&topic(1), "a"), &failed, 4)?);
    assert_eq!(
        s.out_state(&topic(1), "a")?,
        Some(OutState::Settled(failed))
    );
    assert_eq!(next(&mut s, 5)?, None);
    s.put_out(&owed(1, "a"), 6)?;
    assert_eq!(next(&mut s, 7)?.as_deref(), Some("a"));
    assert!(!s.out_shown("telegram", &topic(1), "9")?);
    assert!(shown(&mut s, 1, "a")?);
    assert!(s.out_shown("telegram", &topic(1), "9")?);
    assert!(!s.out_shown("telegram", &topic(2), "9")?, "another one's");
    // One that the client does not take goes no more.
    s.put_out(&owed(1, "b"), 8)?;
    next(&mut s, 9)?;
    let refused = Outcome::Failed {
        failure: Failed::Refused,
        reason: "too long".into(),
        retry_after_ms: None,
    };
    s.out_receipt("telegram", RUN, (&topic(1), "b"), &refused, 9)?;
    s.put_out(&owed(1, "b"), 10)?;
    assert_eq!(next(&mut s, 11)?, None);
    Ok(())
}

#[test]
fn what_a_client_had_in_hand_when_it_ended_is_uncertain_and_never_given_again() -> Done {
    let mut s = store()?;
    s.put_out(&owed(1, "a"), 2)?;
    s.put_out(&latest(2, "t1", "stage", None), 2)?;
    s.put_out(&owed(3, "waits"), 2)?;
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("a"));
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("t1"));
    // The same run says again who it is: what it has stays in its hand.
    s.out_client("telegram", RUN, &["message", "stage"], 4)?;
    assert_eq!(s.out_state(&topic(1), "a")?, Some(OutState::Taken));
    s.out_client("telegram", "run-2", &["message", "stage"], 5)?;
    assert_eq!(s.out_state(&topic(2), "t1")?, None, "it was not owed");
    // That run said no goodbye: for a moment it still can.
    assert_eq!(s.out_state(&topic(1), "a")?, Some(OutState::Taken));
    let given = s.next_out("telegram", "run-2", &[], 6)?.map(|i| i.id);
    assert_eq!(given.as_deref(), Some("waits"), "it holds no other topic");
    assert_eq!(s.next_out("telegram", "run-2", &all(), 10_004)?, None);
    assert_eq!(s.out_state(&topic(1), "a")?, Some(OutState::Taken));
    assert_eq!(s.next_out("telegram", "run-2", &all(), 10_005)?, None);
    assert!(matches!(
        s.out_state(&topic(1), "a")?,
        Some(OutState::Settled(Outcome::Uncertain { .. }))
    ));
    assert!(!shown(&mut s, 1, "a")?, "the late word of the earlier run");
    assert_eq!(next(&mut s, 6)?, None, "the earlier run takes nothing more");
    s.put_out(&owed(1, "a"), 10_007)?;
    assert_eq!(s.next_out("telegram", "run-2", &all(), 10_008)?, None);
    Ok(())
}

#[test]
fn what_is_not_owed_is_only_the_latest_and_ends_by_itself() -> Done {
    let mut s = store()?;
    s.put_out(&latest(1, "s1", "m7", None), 2)?;
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("s1"));
    s.put_out(&latest(1, "s2", "m7", None), 4)?;
    s.put_out(&latest(1, "s3", "m7", None), 5)?;
    s.put_out(&latest(1, "other", "m8", None), 5)?;
    assert_eq!(s.out_state(&topic(1), "s2")?, None, "s3 took its place");
    assert_eq!(
        s.out_state(&topic(1), "s1")?,
        Some(OutState::Taken),
        "in hand"
    );
    assert!(shown(&mut s, 1, "s1")?);
    assert_eq!(next(&mut s, 6)?.as_deref(), Some("s3"));
    s.put_out(&latest(2, "typing", "working", Some(10)), 5)?;
    assert_eq!(next(&mut s, 11)?, None, "nobody took it in time");
    s.put_out(&latest(2, "typing", "working", Some(20)), 12)?;
    assert_eq!(next(&mut s, 13)?.as_deref(), Some("typing"));
    assert_eq!(
        s.out_state(&topic(2), "typing")?,
        None,
        "forgotten as given"
    );
    // An owed one never expires.
    let mut a = owed(3, "a");
    a.expires_at = Some(6);
    s.put_out(&a, 5)?;
    assert_eq!(next(&mut s, 50)?.as_deref(), Some("a"));
    Ok(())
}

#[test]
fn a_client_is_given_only_what_it_shows() -> Done {
    let mut s = FlagStore::memory()?;
    assert_eq!(s.out_kinds("telegram")?, None);
    s.put_out(&owed(1, "a"), 1)?;
    s.put_out(&latest(2, "s", "m", None), 1)?;
    assert_eq!(next(&mut s, 2)?, None, "nobody said to be it");
    s.out_client("telegram", RUN, &["message"], 2)?;
    assert_eq!(s.out_kinds("telegram")?, Some(["message".into()].into()));
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("a"));
    assert_eq!(next(&mut s, 3)?, None);
    assert_eq!(s.next_out("other", RUN, &[], 3)?, None);
    Ok(())
}

#[test]
fn one_given_that_never_reached_the_client_is_given_again() -> Done {
    let mut s = store()?;
    s.put_out(&owed(1, "a"), 2)?;
    s.put_out(&owed(2, "c"), 2)?;
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("a"));
    // The answer with c was lost: the client says that it only has a.
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("c"));
    let has = [(topic(1), "a".to_owned())];
    let given = s.next_out("telegram", RUN, &has, 4)?.map(|i| i.id);
    assert_eq!(given.as_deref(), Some("c"));
    assert_eq!(s.out_state(&topic(1), "a")?, Some(OutState::Taken));
    assert!(s.out_holds("telegram", RUN)?);
    assert!(!s.out_holds("telegram", "run-0")?);
    // Another run cannot give back what this one has.
    assert_eq!(s.next_out("telegram", "run-0", &[], 5)?, None);
    assert_eq!(s.out_state(&topic(2), "c")?, Some(OutState::Taken));
    Ok(())
}

#[test]
fn an_item_is_taken_back_only_while_no_client_has_it() -> Done {
    let mut s = store()?;
    s.put_out(&owed(1, "a"), 2)?;
    s.put_out(&owed(1, "b"), 2)?;
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("a"));
    assert!(!s.take_out_back(&topic(1), "a")?);
    assert!(s.take_out_back(&topic(1), "b")?);
    assert!(shown(&mut s, 1, "a")?);
    assert_eq!(next(&mut s, 4)?, None);
    Ok(())
}

#[test]
fn a_run_that_closes_leaves_uncertain_only_what_it_says_it_has() -> Done {
    let mut s = store()?;
    for n in [1, 2, 3] {
        s.put_out(&owed(n, "a"), 2)?;
        assert_eq!(next(&mut s, 3)?.as_deref(), Some("a"));
    }
    s.out_not_handed("telegram", RUN, (&topic(3), "a"))?;
    assert_eq!(s.out_state(&topic(3), "a")?, Some(OutState::Waiting));
    s.out_close("telegram", RUN, &[(topic(1), "a".into())])?;
    assert_eq!(next(&mut s, 4)?, None, "it takes nothing after it closed");
    assert_eq!(s.out_state(&topic(2), "a")?, Some(OutState::Waiting));
    assert!(shown(&mut s, 1, "a")?, "its answer still counts");
    s.out_client("telegram", "run-2", &["message"], 5)?;
    let given = s.next_out("telegram", "run-2", &[], 6)?;
    assert_eq!(given.map(|i| i.conversation), Some(topic(2)));
    Ok(())
}

/// The next run opens before the goodbye of the one before is handled.
#[test]
fn a_goodbye_that_comes_after_the_next_run_still_counts() -> Done {
    let mut s = store()?;
    for n in [1, 2, 3] {
        s.put_out(&owed(n, "a"), 2)?;
        assert_eq!(next(&mut s, 3)?.as_deref(), Some("a"));
    }
    s.out_client("telegram", "run-2", &["message"], 4)?;
    assert_eq!(s.next_out("telegram", "run-2", &[], 5)?, None);
    assert!(shown(&mut s, 1, "a")?, "it says what it showed");
    // It had the third one; the second never reached it.
    s.out_close("telegram", RUN, &[(topic(3), "a".into())])?;
    let given = s.next_out("telegram", "run-2", &[], 6)?;
    assert_eq!(given.map(|i| i.conversation), Some(topic(2)));
    assert!(s.out_holds("telegram", "run-2")?);
    // The new run says again who it is: that waits for the other no longer.
    s.out_client("telegram", "run-2", &["message"], 9_000)?;
    let has = [(topic(2), "a".to_owned())];
    assert_eq!(s.next_out("telegram", "run-2", &has, 10_004)?, None);
    assert!(matches!(
        s.out_state(&topic(3), "a")?,
        Some(OutState::Settled(Outcome::Uncertain { .. }))
    ));
    assert_eq!(s.out_state(&topic(2), "a")?, Some(OutState::Taken));
    Ok(())
}

#[test]
fn one_given_up_keeps_why_and_is_given_to_nobody() -> Done {
    let mut s = store()?;
    s.put_out(&owed(1, "a"), 2)?;
    s.put_out(&owed(1, "b"), 2)?;
    assert_eq!(next(&mut s, 3)?.as_deref(), Some("a"));
    assert!(!s.out_given_up(&topic(1), "a", "a day", 4)?, "it has it");
    assert!(s.out_given_up(&topic(1), "b", "a day", 4)?);
    assert!(shown(&mut s, 1, "a")?);
    assert_eq!(next(&mut s, 5)?, None);
    let Some(OutState::Settled(Outcome::Failed { reason, .. })) = s.out_state(&topic(1), "b")?
    else {
        panic!("its reason is not kept");
    };
    assert_eq!(reason, "a day");
    assert!(s.out_given_up(&topic(1), "never put", "a day", 4)?);
    Ok(())
}
