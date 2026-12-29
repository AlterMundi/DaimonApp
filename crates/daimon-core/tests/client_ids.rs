//! A client that the core does not name (#1787): its word is read, kept and
//! written back, and this release writes none of its own.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::{Sim, c, caps, config, human};
use daimon_core::client::{CLIENT_ID_MAX, ClientId};
use daimon_core::contract::Request;
use daimon_core::engine::{ConversationBundle, Incoming};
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

/// Puts that word where the record names a client; what was changed.
fn change(path: &Path, word: &str) -> BTreeMap<(String, String), Value> {
    let kept = documents(path);
    let db = rusqlite::Connection::open(path).unwrap();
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
    changed
}

/// The client of a record that has that word, or what is there in its place.
fn of_a_record(word: &str) -> Surface {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    s.conversation("t", "alpha");
    s.say("t", "first");
    let now = s.now;
    drop(s);
    change(&path, word);
    let s = Sim::reopen(&path, config(), caps(), now + 10);
    s.core.home_address(&c("t")).unwrap().surface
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
        assert!(serde_json::from_value::<Surface>(json!(word)).is_err());
    }
    assert!(serde_json::from_value::<Surface>(json!(7)).is_err());
}

/// This release takes nothing from another client and nothing for one, whatever
/// the way in: an earlier one would not open the record (`STATE` of the entry).
#[test]
fn nothing_new_of_another_client_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
    s.conversation("t", "alpha");
    let mut sent = incoming(Surface::Web, Surface::Web);
    sent.dedup = Some("web:1".into());
    let now = s.t();
    s.core.receive(now, sent.clone()).unwrap();
    let before = documents(&path);
    for word in ["native-app", "Not a word"] {
        let (other, now) = (of_a_record(word), s.t());
        let address = incoming(Surface::Web, other).return_address;
        let text = || "hello".to_owned();
        let mut again = sent.clone();
        again.surface = other;
        let core = &mut s.core;
        let refused = [
            core.receive(now, incoming(other, Surface::Web)).map(|_| ()),
            core.receive(now, incoming(Surface::Web, other)).map(|_| ()),
            // Also what came before under the same key.
            core.receive(now, again).map(|_| ()),
            core.notify(now, address.clone(), text()),
            core.notify_state(now, address.clone(), text(), ("topic", "state")),
            core.notify_quietly(now, address.clone(), text(), ("topic", "state")),
            core.renew_or_tell(now, &c("t"), human(), "", address.clone())
                .map(|_| ()),
            core.tell_not_renewed(now, &c("t"), address.clone(), CoreError::Busy(c("t"))),
            core.human_topic(now, &c("t"), "name", address),
            core.set_home_surface(now, &c("t"), other),
        ];
        for (n, refused) in refused.into_iter().enumerate() {
            assert!(
                matches!(refused, Err(CoreError::Rejected(_))),
                "{word} {n}: {refused:?}"
            );
        }
    }
    assert_eq!(documents(&path), before);
}

/// Nor with the package of a handover, wherever it names one; what this
/// conversation has here already may come back to it.
#[test]
fn a_handover_brings_no_other_client() {
    let mut from = Sim::new();
    let sid = from.conversation("t", "alpha");
    from.say("t", "hello");
    from.serve(&sid, "answer");
    let now = from.t();
    from.core
        .set_home_surface(now, &c("t"), Surface::Telegram)
        .unwrap();
    let bundle = from.core.export_conversation(&c("t")).unwrap();
    for word in ["native-app", "Not a word"] {
        for (kind, at) in [
            ("original", "/surface"),
            ("original", "/return_address/surface"),
            ("delivery", "/destination/surface"),
            ("conversation", "/home_surface"),
        ] {
            let mut docs = bundle.docs.clone();
            for doc in docs.get_mut(kind).unwrap().values_mut() {
                *doc.pointer_mut(at).unwrap() = json!(word);
            }
            let other = ConversationBundle::new(c("t"), docs);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("core.sqlite");
            let mut into = Sim::with(config(), Store::open(&path).unwrap(), caps());
            let now = into.t();
            let refused = into.core.import_conversation(now, &other);
            assert!(
                matches!(refused, Err(CoreError::Import(_))),
                "{word} {at}: {refused:?}"
            );
            assert!(documents(&path).is_empty(), "{word} {at}");
            // The same package without it is taken.
            let now = into.t();
            into.core.import_conversation(now, &bundle).unwrap();
        }
        // Its own record goes and comes back.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("t", "alpha");
        s.say("t", "first");
        s.serve(&sid, "one");
        let now = s.now;
        drop(s);
        let changed = change(&path, word);
        let mut s = Sim::reopen(&path, config(), caps(), now + 10);
        let own = s.core.export_conversation(&c("t")).unwrap();
        let now = s.t();
        s.core.import_conversation(now, &own).unwrap();
        for ((kind, id), body) in documents(&path) {
            if let Some(before) = changed.get(&(kind, id)) {
                let after: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(after.get("surface"), before.get("surface"));
                assert_eq!(after.get("destination"), before.get("destination"));
            }
        }
    }
}

/// The reader of a record also takes its fields in order, without their names,
/// and a client as the one name of an object: none of those brings a client in,
/// whichever it is.
#[test]
fn a_handover_says_its_clients_as_they_are_written() {
    let mut from = Sim::new();
    let sid = from.conversation("t", "alpha");
    from.say("t", "hello");
    from.serve(&sid, "answer");
    let now = from.t();
    from.core
        .set_home_surface(now, &c("t"), Surface::Telegram)
        .unwrap();
    let bundle = from.core.export_conversation(&c("t")).unwrap();
    for word in ["web", "native-app"] {
        let in_order = json!([word, "t", null]);
        let as_a_name = json!({ (word): null });
        assert!(word != "web" || serde_json::from_value::<ReturnAddress>(in_order.clone()).is_ok());
        for (kind, at, other) in [
            ("original", "/return_address", &in_order),
            ("delivery", "/destination", &in_order),
            ("original", "/surface", &as_a_name),
            ("original", "/return_address/surface", &as_a_name),
            ("delivery", "/destination/surface", &as_a_name),
            ("conversation", "/home_surface", &as_a_name),
            ("original", "", &in_order),
            ("delivery", "", &in_order),
            ("conversation", "", &in_order),
        ] {
            let mut docs = bundle.docs.clone();
            for doc in docs.get_mut(kind).unwrap().values_mut() {
                *doc.pointer_mut(at).unwrap() = other.clone();
            }
            let other = ConversationBundle::new(c("t"), docs);
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("core.sqlite");
            let mut into = Sim::with(config(), Store::open(&path).unwrap(), caps());
            let now = into.t();
            let refused = into.core.import_conversation(now, &other);
            assert!(
                matches!(&refused, Err(CoreError::Import(why)) if why.contains("as this core writes it")),
                "{word} {kind}{at}: {refused:?}"
            );
            assert!(documents(&path).is_empty(), "{word} {kind}{at}");
        }
    }
    // A conversation that says no home surface is taken.
    let mut docs = bundle.docs.clone();
    for doc in docs.get_mut("conversation").unwrap().values_mut() {
        doc.as_object_mut().unwrap().remove("home_surface");
    }
    let mut into = Sim::new();
    let now = into.t();
    into.core
        .import_conversation(now, &ConversationBundle::new(c("t"), docs))
        .unwrap();
}

/// Two identities that are written alike would be two destinations until the
/// next start, and one from then on.
#[test]
fn a_client_the_core_names_has_no_other_identity() {
    for word in ["telegram", "web", "matrix", "internal"] {
        assert_eq!(ClientId::new(word), None);
        assert!(serde_json::from_value::<ClientId>(json!(word)).is_err());
    }
}

/// A message that still waits, of a client of a later release or with a damaged
/// word: it is served, and the adapter is told no client that is none.
#[test]
fn an_adapter_is_told_no_damaged_word() {
    for (word, told) in [
        ("native-app", json!("native-app")),
        ("Not a word", Value::Null),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("t", "alpha");
        s.say("t", "first");
        let now = s.now;
        drop(s);
        change(&path, word);
        let mut s = Sim::reopen(&path, config(), caps(), now + 10);
        s.boot(&sid);
        let inputs = s.sent.iter().find_map(|(_, request)| match request {
            Request::Prepare { inputs, .. } => Some(serde_json::to_value(inputs).unwrap()),
            _ => None,
        });
        let input = &inputs.unwrap()[0];
        assert_eq!(input.get("surface").unwrap_or(&Value::Null), &told);
        assert!(!input.to_string().contains("Not a word"), "{input}");
        // The record keeps what it had.
        let kept = documents(&path);
        let ((_, _), kept) = kept.iter().find(|((k, _), _)| k == "original").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(kept).unwrap()["surface"],
            word
        );
    }
}

/// Neither a client of a later release nor a damaged word keeps the core from
/// opening; both are served to the end and written back as they were.
#[test]
fn a_record_with_another_client_opens_and_keeps_its_word() {
    let damaged = "No es\nuna palabra ".repeat(9);
    // Longer than anything that is kept for a client, and a word after it.
    let long = "X".repeat(1 << 20);
    for word in [damaged.as_str(), &long, "daimonapp-native"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let mut s = Sim::with(config(), Store::open(&path).unwrap(), caps());
        let sid = s.conversation("t", "alpha");
        s.say("t", "first");
        s.serve(&sid, "one");
        let now = s.now;
        drop(s);

        let changed = change(&path, word);
        assert_eq!(changed.len(), 2, "one original and its answer");

        let mut s = Sim::reopen(&path, config(), caps(), now + 10);
        let surface = s.core.home_address(&c("t")).unwrap().surface;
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
        let told = match word {
            "daimonapp-native" => word,
            _ => "a client not known",
        };
        assert_eq!(shown, told);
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
