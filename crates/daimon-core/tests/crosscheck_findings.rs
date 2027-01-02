//! Findings of the cross-check of the final review (2026-12-13; items 1 and
//! 12): a publication acknowledgement and its receipts are one commit, and the
//! queue and the home address follow admission order across id spaces.

mod common;

use common::{Sim, c, caps, config, human};
use daimon_core::ids::{HumanId, OriginalId, SessionId};
use daimon_core::model::{Audience, DeliveryKind, DeliveryState, InputKind, Surface};
use daimon_core::{CoreConfig, Store};

/// Item 1: a publication acknowledgement and the publication receipts of
/// the originals its delivery covers are one commit: a failed commit
/// leaves neither (and the acknowledgement can be given again), and an
/// acknowledgement never settles an original it does not cover.
#[test]
fn a_publication_acknowledgement_and_its_receipts_are_one_commit() {
    for pass in [0, 1] {
        let mut s = Sim::new();
        let sid = s.conversation("t", "alpha");
        let one = s.say("t", "one");
        s.serve(&sid, "answer one");
        let two = s.say("t", "two");
        s.serve(&sid, "answer two");
        let answer = |s: &Sim, o: &OriginalId| {
            s.obs()
                .deliveries
                .into_iter()
                .find(|d| d.kind == DeliveryKind::Answer && d.covers.contains(o))
                .unwrap()
        };
        let d = answer(&s, &one).id;
        let t = s.t();
        s.core.delivery_sending(t, &d).unwrap();
        s.core.inject_commit_failures_after(pass, 1);
        let mut acked = false;
        for _ in 0..3 {
            let t = s.t();
            if s.core.delivery_published(t, &d, Some("m-1".into())).is_ok() {
                acked = true;
                break;
            }
            // A failed acknowledgement left nothing behind.
            assert!(matches!(
                answer(&s, &one).state,
                DeliveryState::Sending { .. }
            ));
            assert!(s.original(&one).receipts.publication.is_none());
        }
        assert!(acked, "pass {pass}: the acknowledgement was never accepted");
        assert!(matches!(
            answer(&s, &one).state,
            DeliveryState::Published { .. }
        ));
        assert!(
            s.original(&one).receipts.publication.is_some(),
            "pass {pass}: the receipt of the covered original was lost"
        );
        assert!(
            s.original(&two).receipts.publication.is_none(),
            "an acknowledgement settled an original it does not cover"
        );
    }
}

/// A conversation admitted two originals on a core whose ids sort after those
/// that the same store gives once it is opened under another id space
/// ("o-o..." against "o-n..."), and there a third, from another surface and
/// for another audience.
fn across_id_spaces(dir: &tempfile::TempDir) -> (Sim, SessionId, [OriginalId; 3]) {
    let spaced = |space: &str| CoreConfig {
        id_space: space.into(),
        ..config()
    };
    let path = dir.path().join("core.sqlite");
    let mut old = Sim::with(spaced("o"), Store::open(&path).unwrap(), caps());
    let sid = old.conversation("t", "alpha");
    let first = old.say("t", "first");
    let second = old.say("t", "second");
    let now = old.now + 1_000;
    drop(old);
    let mut new = Sim::reopen(&path, spaced("n"), caps(), now);
    let third = new.say_as(
        "t",
        "third",
        Surface::Web,
        InputKind::Text,
        human(),
        Audience::Human {
            id: HumanId::new("200"),
        },
    );
    assert!(
        third < first,
        "the id order must disagree with admission order"
    );
    (new, sid, [first, second, third])
}

/// Item 12: the queue runs in admission order across id spaces, keeping
/// one audience per turn.
#[test]
fn the_queue_runs_in_admission_order_across_id_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, sid, [first, second, third]) = across_id_spaces(&dir);
    s.boot(&sid);
    let (turn, inputs) = s.start(&sid);
    let order: Vec<OriginalId> = inputs.iter().map(|i| i.original.clone()).collect();
    assert_eq!(order, vec![first, second], "not in admission order");
    s.complete(&sid, &turn, "one and two");
    let (_, inputs) = s.start(&sid);
    let order: Vec<OriginalId> = inputs.iter().map(|i| i.original.clone()).collect();
    assert_eq!(order, vec![third]);
}

/// Item 12: the conversation's next notice goes to the surface of its
/// latest admitted human original, not to the one whose id sorts last.
#[test]
fn the_next_notice_goes_to_the_latest_admitted_surface_across_id_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let (mut s, _, _) = across_id_spaces(&dir);
    let t = s.t();
    s.core.stop(t, &c("t"), &human()).unwrap();
    let notice = s
        .obs()
        .deliveries
        .into_iter()
        .find(|d| d.kind == DeliveryKind::Notice && d.text.starts_with("Stopped"))
        .expect("the stop is confirmed with a notice");
    assert_eq!(notice.destination.surface, Surface::Web);
    assert_eq!(notice.destination.conversation, "t@Web");
}
