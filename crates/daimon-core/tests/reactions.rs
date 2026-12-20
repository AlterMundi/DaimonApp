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
    // Once answered and published it is no longer in progress.
    assert!(
        !s.core
            .surface_receipts_in_progress(Surface::Telegram)
            .iter()
            .any(|r| r.original == ask)
    );
}
