//! What a surface may show on a person's own message (#1776), and what an
//! entry rebuilds it from after a restart (review of #1777, item 1).

mod common;

use common::{Sim, caps, config};
use daimon_core::Store;
use daimon_core::model::{DeliveryKind, Surface};
use daimon_core::observe::ReceiptStage;

/// A restart between the answer and its publication: the answered but
/// unpublished message is still followed (it is rebuilt from), and the
/// publication itself, a delivery event, names it, so the reaction moves on
/// to answered instead of staying on incorporated for good.
#[test]
fn an_answer_published_after_a_restart_moves_the_reaction_on() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("t", "alpha");
    let ask = s.say("t", "hello");
    s.serve(&sid, "hi");
    let now = s.now + 10;
    drop(s);
    let mut s = Sim::reopen(&path, config(), caps(), now);

    // What an entry starting now rebuilds from.
    let rebuilt = s.core.surface_receipts_in_progress(Surface::Telegram);
    assert!(
        rebuilt.iter().any(|r| r.original == ask),
        "an answered, unpublished message is left out: {rebuilt:?}"
    );
    let cursor = s.core.store().outbox_bounds().unwrap().1;

    let answer = s
        .obs()
        .deliveries
        .into_iter()
        .find(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&ask))
        .unwrap();
    let t = s.t();
    s.core.delivery_sending(t, &answer.id).unwrap();
    let t = s.t();
    s.core
        .delivery_published(t, &answer.id, Some("m-1".into()))
        .unwrap();

    // The entry reads the outbox after its cursor (following nothing else).
    let (next, changed) = s
        .core
        .surface_receipt_changes(cursor, Vec::new(), Surface::Telegram);
    assert!(next > cursor);
    let stage = changed.iter().find(|r| r.original == ask).map(|r| r.stage);
    assert_eq!(
        stage,
        Some(ReceiptStage::Answered),
        "the publication does not name the message"
    );
    // Answered and published, it is still owed its reaction until the
    // surface confirms it shows it (round 2); then it is done with.
    assert!(
        s.core
            .surface_receipts_in_progress(Surface::Telegram)
            .iter()
            .any(|r| r.original == ask && r.stage == ReceiptStage::Answered)
    );
    let t = s.t();
    s.core
        .surface_receipt_shown(t, &ask, ReceiptStage::Answered)
        .unwrap();
    assert!(
        !s.core
            .surface_receipts_in_progress(Surface::Telegram)
            .iter()
            .any(|r| r.original == ask)
    );
}

/// Review of #1777, round 2: the answer is published, the entry restarts
/// before it writes the final reaction. Reopened, the message is answered,
/// and both what an entry rebuilds from and the changes after its cursor
/// still name it, after any number of restarts, until the surface confirms
/// it shows the final stage; then it is done with, a restart included.
#[test]
fn a_restart_between_the_publication_and_the_reaction_loses_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    let sid = s.conversation("t", "alpha");
    let ask = s.say("t", "hello");
    s.serve(&sid, "hi");
    let answer = s
        .obs()
        .deliveries
        .into_iter()
        .find(|d| d.kind == DeliveryKind::Answer && d.covers.contains(&ask))
        .unwrap();
    let t = s.t();
    s.core.delivery_sending(t, &answer.id).unwrap();
    let t = s.t();
    s.core
        .delivery_published(t, &answer.id, Some("m-1".into()))
        .unwrap();
    let owed = |s: &Sim| {
        s.core
            .surface_receipts_in_progress(Surface::Telegram)
            .into_iter()
            .find(|r| r.original == ask)
            .map(|r| r.stage)
    };
    assert_eq!(owed(&s), Some(ReceiptStage::Answered));

    // Two restarts, the reaction never written.
    for _ in 0..2 {
        let now = s.now + 10;
        drop(s);
        s = Sim::reopen(&path, config(), caps(), now);
        assert_eq!(
            owed(&s),
            Some(ReceiptStage::Answered),
            "a published answer's message is left without its final reaction"
        );
        let cursor = s.core.store().outbox_bounds().unwrap().1;
        let follow: Vec<_> = s
            .core
            .surface_receipts_in_progress(Surface::Telegram)
            .into_iter()
            .map(|r| r.original)
            .collect();
        let (_, changed) = s
            .core
            .surface_receipt_changes(cursor, follow, Surface::Telegram);
        assert!(
            changed
                .iter()
                .any(|r| r.original == ask && r.stage == ReceiptStage::Answered),
            "the changes after the cursor say nothing: {changed:?}"
        );
    }

    // A stage the message is not at confirms nothing.
    let t = s.t();
    s.core
        .surface_receipt_shown(t, &ask, ReceiptStage::Failed)
        .unwrap();
    assert_eq!(owed(&s), Some(ReceiptStage::Answered));
    let t = s.t();
    s.core
        .surface_receipt_shown(t, &ask, ReceiptStage::Answered)
        .unwrap();
    assert_eq!(owed(&s), None);
    let now = s.now + 10;
    drop(s);
    let s = Sim::reopen(&path, config(), caps(), now);
    assert_eq!(owed(&s), None, "shown, and owed again after a restart");
}
