use daimon_core::Store;
use daimon_core::model::{DeliveryState, Surface};
use serde_json::json;

use super::*;
use crate::ledger::sim::{self, Sim};

const TOPIC: &str = "100:8";
const GOAL: &str = "Plant every tree, but \"never\" on a Sunday: x < 3 & y > 4";

fn config(dir: &Path) -> Config {
    serde_json::from_value(json!({
        "dir": dir, "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": TOPIC, "name": "Topic", "harness": "h"},
        "flag_store": "/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": "/r", "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap()
}

fn handover() -> Handover {
    serde_json::from_value(json!({
        "id": "h1", "conversation": TOPIC, "from": "old", "to": "new",
        "expected_revision": 1, "step": "positioned", "lease_until": 9, "started_at": 1_000
    }))
    .unwrap()
}

/// As the import of a move leaves it.
fn moved(dir: &Path, text: &str) -> (Config, Vec<TakenOff>) {
    let c = config(dir);
    let bundle = dir.join("handover-h1.json.gz");
    std::fs::write(dir.join("handover-h1.taken-off.txt"), text).unwrap();
    keep(&c, &handover(), &bundle).unwrap();
    let all = kept(&c);
    (c, all)
}

/// One look of the loop, after a start or a change.
fn look(s: &mut Sim, c: &Config, taken: &TakenOff) -> Result<bool, CoreError> {
    let at = s.t();
    let home = ingress::home(c, None);
    tell(&mut s.core, at, &ConversationId::new(TOPIC), &home, taken)
}

fn told(s: &Sim) -> Vec<(String, String)> {
    (s.core.pending_deliveries(Surface::Telegram).into_iter())
        .filter(|d| d.id.0.starts_with("d-moved-"))
        .map(|d| (d.id.0, d.text))
        .collect()
}

/// Nothing of it is said while nothing runs there. The first turn, whoever
/// opened it, has it told: word for word, once, under the id of the move.
#[test]
fn what_a_move_took_off_is_told_once_from_the_first_turn_on() {
    let dir = tempfile::tempdir().unwrap();
    let (c, all) = moved(dir.path(), GOAL);
    let [taken] = &all[..] else { panic!("{all:?}") };
    let mut s = Sim::new();
    let sid = s.conversation(TOPIC, "h");
    s.boot(&sid);
    assert!(!look(&mut s, &c, taken).unwrap());
    // A result that comes late is no message of its person, and is a turn.
    s.module(TOPIC, "a result");
    let (turn, _) = s.take_prepare(&sid).unwrap();
    assert!(!look(&mut s, &c, taken).unwrap(), "it was not admitted yet");
    let _ = turn;
    s.outcome(
        &sid,
        &turn,
        daimon_core::model::TurnResult::RefusedBeforeWork {
            reason: daimon_core::model::RefusalReason::Unavailable,
            reset: None,
        },
    );
    assert!(told(&s).is_empty());
    s.say(TOPIC, "Which word?");
    s.serve(&sid, "the word is tamarind");
    for _ in 0..2 {
        assert!(look(&mut s, &c, taken).unwrap());
    }
    assert_eq!(told(&s), [("d-moved-h1".into(), GOAL.into())]);
    // One that was told is not told again, whatever becomes of the notice.
    let (id, at) = (daimon_core::ids::DeliveryId::new("d-moved-h1"), s.t());
    s.core.delivery_sending(at, &id).unwrap();
    s.core
        .delivery_published(at, &id, Some("7".into()))
        .unwrap();
    assert!(look(&mut s, &c, taken).unwrap());
    assert!(told(&s).is_empty());
    let shown = (s.obs().deliveries.iter())
        .any(|d| d.id == id && matches!(d.state, DeliveryState::Published { .. }));
    assert!(shown);
}

/// Cut before the write that queues it, or after it.
#[test]
fn a_cut_on_either_side_neither_loses_it_nor_tells_it_twice() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let (c, all) = moved(dir.path(), GOAL);
    let mut s = Sim::with(sim::config(), Store::open(&path).unwrap(), sim::caps());
    let sid = s.conversation(TOPIC, "h");
    s.boot(&sid);
    s.say(TOPIC, "Which word?");
    s.serve(&sid, "the word is tamarind");
    s.core.inject_commit_failures(1);
    assert!(look(&mut s, &c, &all[0]).is_err());
    assert!(told(&s).is_empty());
    for _ in 0..2 {
        let now = s.t().0;
        drop(s);
        s = Sim::reopen(&path, sim::config(), sim::caps(), now);
        assert!(look(&mut s, &c, &kept(&c)[0]).unwrap());
        assert_eq!(told(&s).len(), 1);
    }
}

/// A goal over the limit of a message is told whole, in its parts; and one
/// of before the move is no turn here.
#[test]
fn a_long_one_is_told_whole_and_a_turn_of_before_does_not_count() {
    let dir = tempfile::tempdir().unwrap();
    let (c, all) = moved(dir.path(), &"every day ".repeat(900));
    let mut s = Sim::new();
    let sid = s.conversation(TOPIC, "h");
    s.boot(&sid);
    s.say(TOPIC, "Which word?");
    s.serve(&sid, "the word is tamarind");
    let later = TakenOff {
        since: s.t(),
        ..all[0].clone()
    };
    assert!(!look(&mut s, &c, &later).unwrap());
    assert!(look(&mut s, &c, &all[0]).unwrap());
    let parts = told(&s);
    assert_eq!(parts.len(), 3);
    let all: String = parts.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(all.matches("every day ").count(), 900);
}

/// One tells it, by the write that ends the move: the core, or an opener of
/// an earlier release that ended it. Half way it is nobody yet.
#[test]
fn the_record_of_the_move_says_who_tells_it() {
    let dir = tempfile::tempdir().unwrap();
    let (_, all) = moved(dir.path(), GOAL);
    let record = dir.path().join("move.json");
    assert_eq!(teller(&all[0]), Teller::Core, "no record");
    for (id, state, cleared, is) in [
        ("h1", "moving", false, Teller::NotKnown),
        ("h1", "moving", true, Teller::NotKnown),
        ("h1", "moved", true, Teller::Opener),
        ("h1", "moved", false, Teller::Core),
        ("h2", "moving", true, Teller::Core),
    ] {
        let r = json!({"id": id, "state": state, "cleared": cleared});
        std::fs::write(&record, r.to_string()).unwrap();
        assert_eq!(teller(&all[0]), is, "{r}");
    }
    std::fs::write(&record, "{").unwrap();
    assert_eq!(teller(&all[0]), Teller::NotKnown);
}

/// A move that took nothing off leaves nothing to tell.
#[test]
fn with_nothing_taken_off_there_is_nothing_to_tell() {
    let dir = tempfile::tempdir().unwrap();
    let c = config(dir.path());
    keep(&c, &handover(), &dir.path().join("handover-h1.json.gz")).unwrap();
    assert!(kept(&c).is_empty());
}
