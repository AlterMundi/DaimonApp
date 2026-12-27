//! A long answer on a surface with a length limit (Telegram: 4,096 UTF-16
//! code units per message) is written as ordered parts within the limit,
//! with the result and before anything is posted; each part has its own
//! receipt, the covered original is settled only once every part is
//! published, and neither a restart nor an ambiguous answer reposts a part
//! (review r4 of #1582, item 2).

mod common;

use common::{Sim, caps, config};
use daimon_core::CoreError;
use daimon_core::Store;
use daimon_core::ids::OriginalId;
use daimon_core::model::{Author, Delivery, DeliveryKind, DeliveryState, ResolveAction, Surface};

/// A 10,000-unit answer with multi-byte characters and no line breaks in
/// places: three parts.
fn long_answer() -> String {
    format!(
        "{}\n\n{}\n{}",
        "Primera parte de la respuesta. ".repeat(100),
        "ñandú 🐆 café, ".repeat(300),
        "x".repeat(2_000)
    )
}

fn answer_parts(s: &Sim, o: &OriginalId) -> Vec<Delivery> {
    let mut parts: Vec<Delivery> = s
        .obs()
        .deliveries
        .into_iter()
        .filter(|d| d.kind == DeliveryKind::Answer && d.covers.contains(o))
        .collect();
    parts.sort_by_key(|d| d.part);
    parts
}

fn pending_ids(s: &Sim) -> Vec<String> {
    s.core
        .pending_deliveries(Surface::Telegram)
        .into_iter()
        .map(|d| d.id.0)
        .collect()
}

#[test]
fn a_long_answer_is_written_as_ordered_parts_within_the_limit() {
    let mut s = Sim::new();
    let sid = s.conversation("t", "alpha");
    let ask = s.say("t", "a long question");
    let text = long_answer();
    s.serve(&sid, &text);
    let parts = answer_parts(&s, &ask);
    assert!(parts.len() >= 3, "{} parts", parts.len());
    let n = u32::try_from(parts.len()).unwrap();
    for (i, d) in parts.iter().enumerate() {
        assert_eq!(d.part, u32::try_from(i).unwrap());
        assert_eq!(d.parts, n);
        assert!(
            d.text.encode_utf16().count() <= 4_096,
            "part {i} over the limit"
        );
        assert_eq!(d.state, DeliveryState::Pending);
        // Destination and coverage are those of the answer.
        assert_eq!(d.destination, parts[0].destination);
        assert_eq!(d.destination.message, parts[0].destination.message);
        assert_eq!(d.covers, vec![ask.clone()]);
    }
    assert_eq!(
        parts.iter().map(|d| d.text.as_str()).collect::<String>(),
        text
    );
    // Posted in order.
    let order = pending_ids(&s);
    let ids: Vec<String> = parts.iter().map(|d| d.id.0.clone()).collect();
    assert_eq!(order, ids);
}

#[test]
fn a_restart_after_part_one_and_an_ambiguous_part_two_repost_neither() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("t", "alpha");
    let ask = s.say("t", "a long question");
    s.serve(&sid, &long_answer());
    let parts = answer_parts(&s, &ask);
    assert!(parts.len() >= 3);
    let (one, two, three) = (
        parts[0].id.clone(),
        parts[1].id.clone(),
        parts[2].id.clone(),
    );

    // Part one is posted and acknowledged; the process dies.
    let t = s.t();
    s.core.delivery_sending(t, &one).unwrap();
    let t = s.t();
    s.core
        .delivery_published(t, &one, Some("m-1".into()))
        .unwrap();
    assert!(
        s.original(&ask).receipts.publication.is_none(),
        "settled after one part"
    );
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);

    // After the restart part one is never owed again; part two is next.
    let pending = pending_ids(&s);
    assert!(
        !pending.contains(&one.0),
        "part one reposted after a restart"
    );
    assert_eq!(pending.first(), Some(&two.0));

    // Part two is posted and its answer is ambiguous: uncertain, never
    // posted again by itself, and the original is not settled.
    let t = s.t();
    s.core.delivery_sending(t, &two).unwrap();
    let t = s.t();
    s.core.delivery_unacknowledged(t, &two).unwrap();
    let pending = pending_ids(&s);
    assert!(!pending.contains(&one.0) && !pending.contains(&two.0));
    assert_eq!(pending.first(), Some(&three.0));
    let state = |s: &Sim, id: &daimon_core::ids::DeliveryId| {
        s.obs()
            .deliveries
            .into_iter()
            .find(|d| &d.id == id)
            .unwrap()
            .state
    };
    assert!(matches!(state(&s, &two), DeliveryState::Uncertain { .. }));

    // The remaining parts are published; the original is still not settled
    // while part two is uncertain.
    for d in answer_parts(&s, &ask).into_iter().skip(2) {
        let t = s.t();
        s.core.delivery_sending(t, &d.id).unwrap();
        let t = s.t();
        s.core.delivery_published(t, &d.id, None).unwrap();
    }
    assert!(pending_ids(&s).is_empty());
    assert!(s.original(&ask).receipts.publication.is_none());

    // A restart reposts nothing; part one stays published.
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);
    assert!(
        pending_ids(&s).is_empty(),
        "a part reposted after the second restart"
    );
    assert!(matches!(state(&s, &one), DeliveryState::Published { .. }));

    // The human settles part two: only then is the original settled.
    let t = s.t();
    s.core.delivery_published(t, &two, None).unwrap();
    assert!(s.original(&ask).receipts.publication.is_some());
}

#[test]
fn a_part_in_flight_at_a_restart_is_uncertain_not_reposted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("t", "alpha");
    let ask = s.say("t", "a long question");
    s.serve(&sid, &long_answer());
    let parts = answer_parts(&s, &ask);
    let t = s.t();
    s.core.delivery_sending(t, &parts[0].id).unwrap();
    let t = s.t();
    s.core.delivery_published(t, &parts[0].id, None).unwrap();
    // Part two's POST is in flight when the process dies.
    let t = s.t();
    s.core.delivery_sending(t, &parts[1].id).unwrap();
    let now = s.now + 10;
    drop(s);
    let s = Sim::reopen(&path, config(), caps(), now);
    let pending = pending_ids(&s);
    assert!(!pending.contains(&parts[0].id.0) && !pending.contains(&parts[1].id.0));
    assert_eq!(pending.first(), Some(&parts[2].id.0));
}

/// The same resolution, late or repeated, never acts on a later attempt of
/// the same delivery: sent again and lost again it is another one, however it
/// was lost (its answer, or a cut), also at the same instant, and across a
/// restart. Someone who looked at the second one can settle it.
#[test]
fn a_repeated_resolution_never_settles_a_later_attempt() {
    for (cut, last) in [
        (false, ResolveAction::SendAgain),
        (true, ResolveAction::SendAgain),
        (false, ResolveAction::Settled),
        (true, ResolveAction::Settled),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("t", "alpha");
        let ask = s.say("t", "a question");
        s.serve(&sid, "an answer");
        let id = answer_parts(&s, &ask)[0].id.clone();
        // One instant throughout: the clock does not tell the attempts apart.
        let now = s.t();
        let lose = |s: &mut Sim| {
            s.core.delivery_sending(now, &id).unwrap();
            if !cut {
                s.core.delivery_unacknowledged(now, &id).unwrap();
            }
        };
        let reopen = |s: Sim| {
            drop(s);
            Sim::reopen(&path, config(), caps(), now.0)
        };
        let resolve = |s: &mut Sim, attempt: &str, action: ResolveAction| {
            let by = Author::Module {
                name: "test".into(),
            };
            s.core
                .resolve_delivery(now, (&id, attempt), action, by, "looked".into())
        };
        let state = |s: &Sim| answer_parts(s, &ask)[0].state.clone();

        lose(&mut s);
        let mut s = reopen(s);
        let first = state(&s).attempt().unwrap();
        resolve(&mut s, &first, ResolveAction::SendAgain).unwrap();
        // While it is owed there is nothing to settle.
        let owed = resolve(&mut s, &first, ResolveAction::SendAgain);
        assert!(matches!(owed, Err(CoreError::NotUncertain(_))), "{owed:?}");
        lose(&mut s);
        let mut s = reopen(s);
        let second = state(&s);
        for repeated in [ResolveAction::SendAgain, ResolveAction::Settled] {
            for attempt in [first.as_str(), ""] {
                let r = resolve(&mut s, attempt, repeated);
                assert!(matches!(r, Err(CoreError::AnotherAttempt(_))), "{r:?}");
                assert_eq!(state(&s), second, "cut: {cut}");
            }
        }
        assert!(pending_ids(&s).is_empty());

        resolve(&mut s, &second.attempt().unwrap(), last).unwrap();
        let again = pending_ids(&s).contains(&id.0);
        assert_eq!(again, last == ResolveAction::SendAgain);
    }
}
