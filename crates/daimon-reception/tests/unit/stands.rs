use daimon_core::store::Store;
use daimon_engine_flag::{ConversationKey, EntryPoint, Gave, Giving, IngressKind, Way};
use rusqlite::Connection;

use super::*;

const ID: &str = "0190aaaa-0000-4000-8000-000000000001";

/// Two conversations of a being, with what each core has, and its journal.
struct Being {
    dir: tempfile::TempDir,
    journal: FlagStore,
    config: Config,
    all: Vec<Conversation>,
}

impl Being {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let known = |id: &str| Conversation {
            id: id.into(),
            topic: Some(format!("topic-{id}")),
            session: Some(1),
            store: dir.path().join(id),
            name: id.into(),
            status: None,
        };
        let all = vec![known("1:8"), known("1:9")];
        drop(Store::open(&all[0].store).unwrap());
        let config = Config {
            person: "100".into(),
            index: "/none".into(),
            main: Some("1:8".into()),
            listen: None,
            devices: None,
            accepts: None,
            files: None,
            alerts: None,
            reads: None,
            state: None,
            sounds: None,
        };
        let journal = FlagStore::open(&dir.path().join("flag.sqlite")).unwrap();
        Self {
            dir,
            journal,
            config,
            all,
        }
    }

    fn gives(&mut self, to: &str, author: &Value) {
        let payload = json!({"text": "Hello", "author": author});
        let (key, dedup) = (ConversationKey::new(to), format!("web:{ID}"));
        let (point, kind) = (EntryPoint::Web, IngressKind::Human);
        let given = (self.journal).journal_for_owner(&key, point, kind, &dedup, &payload, 1);
        given.unwrap();
    }

    fn keeps(&self, at: usize, kind: &str, doc: &Value) {
        let core = Connection::open(&self.all[at].store).unwrap();
        let id = doc["id"].as_str().unwrap();
        let sql = "INSERT OR REPLACE INTO docs(kind,id,body) VALUES(?1,?2,?3)";
        core.execute(sql, [kind, id, &doc.to_string()]).unwrap();
    }

    fn asks(&self, id: &str) -> Result<Stands, Refusal> {
        let mut cores = Cores::of(&self.config.person);
        let journal = self.dir.path().join("flag.sqlite");
        let id = OriginalId(id.into());
        stands(&self.config, &journal, &self.all, &mut cores, &id)
    }

    fn here(&self) -> Value {
        match self.asks(ID) {
            Ok(Stands::Here(here)) => {
                json!(here.receipt(&self.config, OriginalId(ID.into())))
            }
            other => panic!("{other:?}"),
        }
    }
}

fn original(person: &str, phase: &str, attempts: &Value) -> Value {
    json!({"id": "o-1", "conversation": "1:8", "author": {"kind": "human", "id": person},
        "surface": "web", "kind": {"kind": "text"}, "text": "Hello", "attachments": [],
        "return_address": {"surface": "web", "conversation": "app", "message": "door:1"},
        "audience": {"kind": "everyone"}, "obligation": null, "refers_to": null,
        "receipts": {"reception": 1, "incorporation": null, "publication": null},
        "consultation": null, "phase": {"phase": phase}, "attempts": attempts,
        "dedup": format!("web:{ID}")})
}

fn turn(state: &Value) -> Value {
    json!({"id": "t-1", "session": "s-1", "conversation": "1:8", "kind": {"kind": "originals"},
        "originals": ["o-1"], "state": state, "started_at": 1, "deadline": 2,
        "interrupt_requested": null, "progress": [], "consultations": []})
}

fn attempt() -> Value {
    json!({"id": "a-1", "original": "o-1", "turn": "t-1", "via": "submit",
        "state": "incorporated", "evidence": []})
}

#[test]
fn it_says_how_far_a_message_went_as_its_core_has_it_now() {
    let mut being = Being::new();
    assert_eq!(being.asks(ID), Ok(Stands::Nowhere));
    being.gives("1:8", &json!("100"));
    let said = being.here();
    assert_eq!(
        (&said["phase"], &said["turn"], &said["topic"], &said["text"]),
        (
            &json!("journaled"),
            &json!(null),
            &json!("topic-1:8"),
            &json!("Hello")
        )
    );
    being.keeps(0, "original", &original("100", "queued", &json!([])));
    assert_eq!(being.here()["phase"], json!("queued"));
    being.keeps(0, "attempt", &attempt());
    for (state, says) in [
        (json!({"state": "running"}), "running"),
        (json!({"state": "recovering"}), "running"),
        (json!({"state": "withdrawn"}), "not_started"),
        (
            json!({"state": "finished", "at": 3, "result": {"result": "uncertain"}}),
            "uncertain",
        ),
    ] {
        being.keeps(0, "original", &original("100", "accepted", &json!(["a-1"])));
        being.keeps(0, "turn", &turn(&state));
        let said = being.here();
        assert_eq!(said["turn"], json!({"id": "t-1", "state": says}));
        assert_eq!(
            (&said["id"], &said["local_turn"]),
            (&json!(ID), &json!(null))
        );
        assert_eq!(said["sha256"], json!(sha256("Hello")));
    }
}

/// The journal forgets what was applied long ago, and the core does not.
#[test]
fn it_is_found_in_any_core_when_the_journal_has_it_no_more() {
    let being = Being::new();
    drop(Store::open(&being.all[1].store).unwrap());
    being.keeps(1, "original", &original("100", "answered", &json!(["a-1"])));
    let said = being.here();
    assert_eq!(
        (&said["phase"], &said["topic"], &said["turn"]),
        (&json!("answered"), &json!("topic-1:9"), &json!(null))
    );
}

/// Nobody acts on a message of another person, and who cannot look does not say
/// that there is none.
#[test]
fn another_persons_and_not_known_are_no_absence() {
    let mut being = Being::new();
    assert_eq!(being.asks("x"), Err(Refusal::Invalid));
    being.keeps(0, "original", &original("200", "answered", &json!([])));
    assert_eq!(being.asks(ID), Ok(Stands::Foreign));
    being.gives("1:8", &json!(100));
    assert_eq!(being.asks(ID), Ok(Stands::Foreign));

    let mut being = Being::new();
    being.gives("1:9", &json!(200));
    assert_eq!(being.asks(ID), Ok(Stands::Foreign));

    let being = Being::new();
    std::fs::write(&being.all[1].store, "this is no store of anything at all").unwrap();
    assert!(matches!(being.asks(ID), Err(Refusal::Unavailable(_))));
    let being = Being::new();
    std::fs::remove_file(being.dir.path().join("flag.sqlite")).unwrap();
    assert!(matches!(being.asks(ID), Err(Refusal::Unavailable(_))));
}

/// The order in which they are found says nothing: two that are not one thing,
/// and one that does not say whose it is, are not known.
#[test]
fn what_cannot_be_told_is_not_known_and_none_is_chosen() {
    let unknown = |being: &Being| {
        let it = being.asks(ID);
        assert!(matches!(it, Err(Refusal::Unavailable(_))), "{it:?}");
    };
    for (one, two) in [(100, 200), (200, 100), (100, 100)] {
        let mut being = Being::new();
        being.gives("1:8", &json!(one));
        being.gives("1:9", &json!(two));
        unknown(&being);
    }
    let mut being = Being::new();
    being.gives("1:9", &Value::Null);
    unknown(&being);
    // two cores have it, and the journal none
    let being = Being::new();
    drop(Store::open(&being.all[1].store).unwrap());
    for core in 0..2 {
        being.keeps(core, "original", &original("100", "answered", &json!([])));
    }
    unknown(&being);
}

/// An order is kept by no core: it is here, as it was typed, and also after the
/// journal forgot its words.
#[test]
fn an_order_that_a_door_gave_is_here_after_it_was_applied() {
    let mut being = Being::new();
    let mut gives = |person: &str, n: u8| {
        let text = "#One /stop";
        let (dedup, item) = (
            format!("web:{}{n}", &ID[..35]),
            json!({"op": "stop", "typed": text, "author": 100}),
        );
        let gave = Gave {
            person,
            to: "1:9",
            chosen: false,
            text: "/stop",
            typed: Some(text),
            recording: None,
            files: &[],
        };
        let it = Giving {
            dedup: &dedup,
            gave,
            way: Way::Control,
            item: &item,
            refused: None,
        };
        being.journal.give(it, 1).unwrap();
    };
    gives("100", 1);
    gives("200", 2);
    let said = being.here();
    assert_eq!(
        (&said["text"], &said["phase"], &said["topic"]),
        (
            &json!("#One /stop"),
            &json!("journaled"),
            &json!("topic-1:9")
        )
    );
    assert_eq!(said["sha256"], json!(sha256("#One /stop")));
    let raw = Connection::open(being.dir.path().join("flag.sqlite")).unwrap();
    raw.execute("DELETE FROM journal", []).unwrap();
    let said = being.here();
    assert_eq!(
        (&said["conversation"], &said["sha256"], &said["phase"]),
        (&json!("1:9"), &Value::Null, &json!("journaled"))
    );
    let other = format!("{}2", &ID[..35]);
    assert_eq!(being.asks(&other), Ok(Stands::Foreign));
}
