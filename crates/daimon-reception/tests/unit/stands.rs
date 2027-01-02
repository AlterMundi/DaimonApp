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

    /// As a door gives it.
    fn gives(&mut self, to: &str, person: &str) {
        let item = json!({"text": "Hello", "author": person, "door": {"unit": "u"}});
        let gave = Gave {
            person,
            to,
            chosen: None,
            text: "Hello",
            typed: None,
            recording: None,
            files: &[],
        };
        let it = Giving {
            dedup: &identity(ID),
            gave,
            way: Way::Words,
            item: &item,
            refused: None,
        };
        let releases = crate::releases::installed(self.dir.path(), &[("core-b", true)]);
        self.journal.give(it, &releases, 1).unwrap();
    }

    /// As the Gateway writes it.
    fn came(&mut self, to: &str, dedup: &str) {
        let payload = json!({"text": "Hello", "author": 100, "return": {"message": ID}});
        let (point, kind) = (EntryPoint::Web, IngressKind::Human);
        let key = ConversationKey::new(to);
        let given = (self.journal).journal_for_owner(&key, point, kind, dedup, &payload, 1);
        given.unwrap();
    }

    fn keeps(&self, at: usize, kind: &str, doc: &Value) {
        let core = Connection::open(&self.all[at].store).unwrap();
        let id = doc["id"].as_str().unwrap();
        let sql = "INSERT OR REPLACE INTO docs(kind,id,body) VALUES(?1,?2,?3)";
        core.execute(sql, [kind, id, &doc.to_string()]).unwrap();
    }

    fn asks(&self, id: &str) -> Result<Stands, Refusal> {
        let mut cores = Cores::of(&self.config.person, None);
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
        "return_address": {"surface": "web", "conversation": "app", "message": identity(ID)},
        "audience": {"kind": "everyone"}, "obligation": null, "refers_to": null,
        "receipts": {"reception": 1, "incorporation": null, "publication": null},
        "consultation": null, "phase": {"phase": phase}, "attempts": attempts,
        "dedup": identity(ID)})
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
    assert_eq!(being.asks(ID), Ok(Stands::NotKnown));
    being.gives("1:8", "100");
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
fn it_is_where_it_was_given_when_the_journal_has_it_no_more() {
    let mut being = Being::new();
    drop(Store::open(&being.all[1].store).unwrap());
    being.gives("1:9", "100");
    let raw = Connection::open(being.dir.path().join("flag.sqlite")).unwrap();
    raw.execute("DELETE FROM journal", []).unwrap();
    let mut there = original("100", "answered", &json!(["a-1"]));
    being.keeps(1, "original", &there);
    let said = being.here();
    assert_eq!(
        (&said["phase"], &said["topic"], &said["turn"]),
        (&json!("answered"), &json!("topic-1:9"), &json!(null))
    );
    // the release before that took it calls it as one of the Gateway
    there["dedup"] = json!(format!("web:{ID}"));
    being.keeps(1, "original", &there);
    assert_eq!(being.here(), said);
    // and one of the Gateway under the same id is not it
    there["return_address"]["message"] = json!(ID);
    being.keeps(1, "original", &there);
    assert_eq!(being.here()["phase"], json!("journaled"));
}

/// Nobody acts on a message of another person, and who cannot look does not say
/// that there is none.
#[test]
fn another_persons_and_not_known_are_no_absence() {
    let mut being = Being::new();
    assert_eq!(being.asks("x"), Err(Refusal::Invalid));
    being.gives("1:8", "100");
    being.keeps(0, "original", &original("200", "answered", &json!([])));
    assert_eq!(being.asks(ID), Ok(Stands::Foreign));

    let mut being = Being::new();
    being.gives("1:9", "200");
    assert_eq!(being.asks(ID), Ok(Stands::Foreign));

    let mut being = Being::new();
    being.gives("1:9", "100");
    std::fs::write(&being.all[1].store, "this is no store of anything at all").unwrap();
    assert!(matches!(being.asks(ID), Err(Refusal::Unavailable(_))));
    let being = Being::new();
    std::fs::remove_file(being.dir.path().join("flag.sqlite")).unwrap();
    assert!(matches!(being.asks(ID), Err(Refusal::Unavailable(_))));
}

/// What came by the Gateway is there, and this door says neither that it arrived
/// nor that there is no such message: with its row, and when only a core has it.
#[test]
fn of_what_no_door_gave_it_says_that_it_does_not_know() {
    for dedup in [format!("web:{ID}"), "instruction:another".into()] {
        let mut being = Being::new();
        being.came("1:8", &dedup);
        assert_eq!(being.asks(ID), Ok(Stands::NotKnown), "{dedup}");
        let mut there = original("100", "answered", &json!([]));
        there["dedup"] = json!(dedup);
        there["return_address"]["message"] = json!(ID);
        being.keeps(0, "original", &there);
        assert_eq!(being.asks(ID), Ok(Stands::NotKnown), "{dedup}");
        let raw = Connection::open(being.dir.path().join("flag.sqlite")).unwrap();
        raw.execute("DELETE FROM journal", []).unwrap();
        assert_eq!(being.asks(ID), Ok(Stands::NotKnown), "{dedup}");
    }
}

/// An order is kept by no core: it is here, as it was typed, and also after the
/// journal forgot its words.
#[test]
fn an_order_that_a_door_gave_is_here_after_it_was_applied() {
    let mut being = Being::new();
    let mut gives = |person: &str, n: u8| {
        let text = "#One /stop";
        let (dedup, item) = (
            identity(&format!("{}{n}", &ID[..35])),
            json!({"op": "stop", "typed": text, "author": 100}),
        );
        let gave = Gave {
            person,
            to: "1:9",
            chosen: None,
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
        let releases = crate::releases::installed(being.dir.path(), &[("core-b", true)]);
        being.journal.give(it, &releases, 1).unwrap();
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

/// What they said aloud is known once its conversation has it, and what they wrote beside
/// it is none of it.
#[test]
fn what_was_said_is_apart_from_what_was_written() {
    let mut being = Being::new();
    let words = |being: &Being| match being.asks(ID) {
        Ok(Stands::Here(here)) => here.words().map(str::to_owned),
        other => panic!("{other:?}"),
    };
    being.gives("1:8", "100");
    assert_eq!(words(&being), None, "it is not known yet");
    let both = words::with_said("Look at this", "It hums");
    for (kind, text, says) in [
        ("voice_transcript", "It hums", "It hums"),
        ("voice_transcript", both.as_str(), "It hums"),
        ("file", "Look at this", ""),
        ("text", both.as_str(), ""),
    ] {
        let mut it = original("100", "queued", &json!([]));
        (it["kind"], it["text"]) = (json!({"kind": kind}), json!(text));
        being.keeps(0, "original", &it);
        assert_eq!(words(&being).as_deref(), Some(says), "{kind} {text}");
    }
}
