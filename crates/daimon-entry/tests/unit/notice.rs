use daimon_core::Store;
use daimon_core::ids::DeliveryId;
use daimon_core::model::{DeliveryKind, Surface};
use daimon_engine_flag::{ConversationKey, Engine, FlagStore};

use super::*;
use crate::Config;
use crate::ingress::{self, Item};
use crate::ledger::sim::{self, Sim};

const TOPIC: &str = "100:8";

fn config() -> Config {
    serde_json::from_value(json!({
        "dir": "/d", "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": TOPIC, "name": "Topic", "harness": "h"},
        "flag_store": "/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": "/r", "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap()
}

fn say(s: &mut Sim, text: &str) -> Result<(), CoreError> {
    let (at, home) = (s.t(), ingress::home(&config(), None));
    tell(
        &mut s.core,
        at,
        &ConversationId::new(TOPIC),
        &home,
        "disk",
        text,
    )
}

fn at(s: &Sim) -> &'static str {
    state(&s.core, &id("disk"))
}

/// As it comes from the journal: a notice, and no turn. The alert beside it is
/// an original, as it was.
#[test]
fn the_item_of_the_journal_is_said_and_begins_no_turn() {
    let mut store = FlagStore::memory().unwrap();
    let key = ConversationKey::new(TOPIC);
    store.assign(&key, Engine::New, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let releases = crate::releases::installed(dir.path(), &[("core-b", true)]);
    store
        .journal_notice(&key, "disk", "The disk is full", &releases, 2)
        .unwrap();
    let all = store.claim_conversation(Engine::New, &key, 3, 9).unwrap();
    let Item::Notice { dedup, text } = ingress::item(&config(), &all[0]) else {
        panic!("{:?}", all[0])
    };
    assert_eq!((&*dedup, &*text), ("disk", "The disk is full"));
    let mut alert = all[0].clone();
    alert.payload["kind"] = json!("alert");
    let alert = ingress::item(&config(), &alert);
    assert!(matches!(alert, Item::Original(_)), "{alert:?}");

    let mut s = Sim::new();
    let sid = s.conversation(TOPIC, "h");
    s.boot(&sid);
    say(&mut s, &text).unwrap();
    assert!(s.take_prepare(&sid).is_none());
    let told = s.core.pending_deliveries(Surface::Telegram);
    assert_eq!(told.len(), 1);
    assert_eq!(
        (told[0].kind, &*told[0].text),
        (DeliveryKind::Notice, "The disk is full")
    );
}

#[test]
fn a_cut_on_either_side_neither_loses_it_nor_tells_it_twice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(sim::config(), Store::open(&path).unwrap(), sim::caps());
    s.conversation(TOPIC, "h");
    s.core.inject_commit_failures(1);
    assert!(say(&mut s, "x").is_err());
    assert_eq!(at(&s), "taken");
    for _ in 0..2 {
        let now = s.t().0;
        drop(s);
        s = Sim::reopen(&path, sim::config(), sim::caps(), now);
        say(&mut s, "x").unwrap();
        assert_eq!(s.core.pending_deliveries(Surface::Telegram).len(), 1);
    }
}

#[test]
fn how_it_went_is_what_its_delivery_says_and_of_several_parts_the_worst() {
    let mut s = Sim::new();
    s.conversation(TOPIC, "h");
    assert_eq!(at(&s), "taken");
    say(&mut s, &"every day ".repeat(900)).unwrap();
    let parts: Vec<DeliveryId> = (s.core.pending_deliveries(Surface::Telegram).into_iter())
        .map(|d| d.id)
        .collect();
    assert_eq!(parts.len(), 3);
    assert_eq!(at(&s), "pending");
    for id in &parts {
        let t = s.t();
        s.core.delivery_sending(t, id).unwrap();
        assert_eq!(at(&s), "pending");
    }
    for id in &parts[1..] {
        let t = s.t();
        s.core.delivery_published(t, id, None).unwrap();
    }
    let t = s.t();
    s.core.delivery_unacknowledged(t, &parts[0]).unwrap();
    assert_eq!(at(&s), "in_doubt");
    let t = s.t();
    s.core.delivery_published(t, &parts[0], None).unwrap();
    assert_eq!(at(&s), "delivered");
}
