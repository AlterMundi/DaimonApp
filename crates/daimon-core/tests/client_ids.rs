//! A client that the core does not name (#1787): its word is read, kept and
//! written back, and this release writes none of its own.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::{Sim, c, caps, config, human};
use daimon_core::client::{CLIENT_ID_MAX, ClientId};
use daimon_core::engine::Incoming;
use daimon_core::model::{Audience, InputKind, ReturnAddress, Surface, WakeClass};
use daimon_core::{CoreError, Store};
use serde_json::{Value, json};

/// Every document of the record, as it is written.
fn documents(path: &Path) -> BTreeMap<(String, String), String> {
    let db = rusqlite::Connection::open(path).unwrap();
    let mut all = db.prepare("SELECT kind, id, body FROM docs").unwrap();
    let rows = all.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)));
    rows.unwrap().collect::<Result<_, _>>().unwrap()
}

fn incoming(surface: Surface, back: Surface) -> Incoming {
    Incoming {
        conversation: c("t"),
        author: human(),
        surface,
        kind: InputKind::Text,
        text: "hello".into(),
        attachments: Vec::new(),
        return_address: ReturnAddress {
            surface: back,
            conversation: "t".into(),
            message: None,
        },
        audience: Audience::Everyone,
        wake: WakeClass::default(),
        dedup: None,
        envelope: None,
    }
}

fn read(word: &str) -> Surface {
    serde_json::from_value(json!(word)).unwrap()
}

#[test]
fn the_words_of_today_are_read_and_written_as_before() {
    for (word, surface) in [
        ("telegram", Surface::Telegram),
        ("web", Surface::Web),
        ("matrix", Surface::Matrix),
        ("internal", Surface::Internal),
    ] {
        assert_eq!(read(word), surface);
        assert_eq!(
            serde_json::to_string(&surface).unwrap(),
            format!("{word:?}")
        );
        assert_eq!(surface.client(), word);
    }
}

#[test]
fn a_word_from_outside_is_checked() {
    let longest = "a".repeat(CLIENT_ID_MAX);
    for word in ["daimonapp-native", "app2", &longest] {
        let id = ClientId::new(word).unwrap();
        assert_eq!(id.as_str(), word);
        assert_eq!(read(word), Surface::Client(id));
    }
    let long = "a".repeat(CLIENT_ID_MAX + 1);
    for word in ["", "App", "a b", "a\nb", "a_b", "ñ", &long] {
        assert_eq!(ClientId::new(word), None, "{word:?}");
    }
    assert!(serde_json::from_value::<Surface>(json!(7)).is_err());
}

#[test]
fn no_message_comes_with_what_is_no_word() {
    let mut s = Sim::new();
    s.conversation("t", "alpha");
    let wrong = read("Not a word");
    for (from, to) in [(wrong, Surface::Web), (Surface::Web, wrong)] {
        let now = s.t();
        let refused = s.core.receive(now, incoming(from, to));
        assert!(
            matches!(refused, Err(CoreError::Rejected(_))),
            "{refused:?}"
        );
    }
    assert!(s.obs().originals.is_empty());
}

/// Neither a client of a later release nor a damaged word keeps the core from
/// opening; both are served to the end and written back as they were.
#[test]
fn a_record_with_another_client_opens_and_keeps_its_word() {
    let damaged = "No es\nuna palabra ".repeat(9);
    for word in ["daimonapp-native", damaged.as_str()] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("t", "alpha");
        s.say("t", "first");
        s.serve(&sid, "one");
        let now = s.now;
        drop(s);

        let kept = documents(&path);
        let db = rusqlite::Connection::open(&path).unwrap();
        let mut changed = BTreeMap::new();
        for ((kind, id), body) in &kept {
            let mut doc: Value = serde_json::from_str(body).unwrap();
            match kind.as_str() {
                "original" => {
                    doc["surface"] = json!(word);
                    doc["return_address"]["surface"] = json!(word);
                }
                "delivery" => doc["destination"]["surface"] = json!(word),
                _ => continue,
            }
            db.execute(
                "UPDATE docs SET body = ?1 WHERE kind = ?2 AND id = ?3",
                rusqlite::params![doc.to_string(), kind, id],
            )
            .unwrap();
            changed.insert((kind.clone(), id.clone()), doc);
        }
        drop(db);
        assert_eq!(changed.len(), 2, "one original and its answer");

        let mut s = Sim::reopen(&path, config(), caps(), now + 10);
        let surface = read(word);
        let pending = s.core.pending_deliveries(surface);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].destination.surface, surface);
        assert!(s.core.pending_deliveries(Surface::Telegram).is_empty());
        // Its delivery takes a receipt, so both documents are written again.
        let at = s.t();
        s.core.delivery_sending(at, &pending[0].id).unwrap();
        s.core.delivery_published(at, &pending[0].id, None).unwrap();
        // What is shown of it is never what is no word.
        let shown = surface.client();
        assert!(shown == word || !shown.contains('\n') && shown.len() < 64);
        drop(s);
        for ((kind, id), body) in documents(&path) {
            let doc: Value = serde_json::from_str(&body).unwrap();
            match kind.as_str() {
                "original" => {
                    assert_eq!(doc["surface"], word);
                    assert_eq!(doc["return_address"]["surface"], word);
                }
                "delivery" => {
                    assert_eq!(doc["destination"]["surface"], word);
                    assert_ne!(doc, changed[&(kind, id)], "it was written again");
                }
                _ => {}
            }
        }
    }
}
