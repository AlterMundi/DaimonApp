use daimon_core::files::digest_of;
use daimon_core::store::Store;
use daimon_stream::{FILE, Index, Words};
use rusqlite::Connection;
use serde_json::json;

use super::*;

/// A being with one conversation that has a core, and one that has none here.
struct Being {
    dir: tempfile::TempDir,
    index: Index,
    core: Connection,
}

impl Being {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let core = dir.path().join("core.sqlite");
        drop(Store::open(&core).unwrap());
        let mut index = Index::open(&dir.path().join(FILE), "100").unwrap();
        for (id, topic, session, store) in [
            ("1:8", Some("topic-8"), Some(5), core.clone()),
            ("1:9", None, None, dir.path().join("none.sqlite")),
        ] {
            let topic = topic.map(str::to_owned);
            let one = Conversation {
                id: id.into(),
                topic,
                session,
                store,
                name: id.into(),
                status: None,
            };
            index.knows(&one).unwrap();
        }
        let core = Connection::open(core).unwrap();
        Self { dir, index, core }
    }

    fn keeps(&self, kind: &str, doc: &Value) {
        let sql = "INSERT OR REPLACE INTO docs(kind,id,body) VALUES(?1,?2,?3)";
        let id = doc["id"].as_str().unwrap();
        self.core
            .execute(sql, [kind, id, &doc.to_string()])
            .unwrap();
    }

    fn row(&mut self, seq: i64, kind: &str, shown: &str, words: Option<(&'static str, &str)>) {
        self.linked(seq, kind, shown, words, None, &json!({}));
    }

    fn linked(
        &mut self,
        seq: i64,
        kind: &str,
        shown: &str,
        words: Option<(&'static str, &str)>,
        part: Option<&str>,
        links: &Value,
    ) {
        self.told_by("core_originals", seq, kind, shown, words, part, links);
    }

    #[allow(clippy::too_many_arguments, reason = "each is a column of the row")]
    fn told_by(
        &mut self,
        source: &str,
        seq: i64,
        kind: &str,
        shown: &str,
        words: Option<(&'static str, &str)>,
        part: Option<&str>,
        links: &Value,
    ) {
        let words = words.map(|(doc, id)| Words {
            core: "1:8".into(),
            doc,
            id: id.into(),
            part: part.map(str::to_owned),
        });
        let line = Line {
            seq,
            kind: kind.into(),
            source: source.into(),
            key: format!("k{seq}"),
            at: "2027-01-01T00:00:00.000Z".into(),
            shown: Some(shown.into()),
            words,
            links: links.to_string(),
        };
        assert!(self.index.put(&[line]).unwrap().is_empty());
    }

    fn door(&self) -> Door {
        let index = self.dir.path().join(FILE);
        Door::open(&Config {
            person: "100".into(),
            index,
            main: None,
            listen: None,
            devices: None,
            accepts: None,
            files: None,
            alerts: None,
            reads: None,
            state: None,
            sounds: None,
        })
        .unwrap()
    }
}

fn said(id: &str, audience: &Value, text: &str) -> Value {
    json!({"id": id, "turn": null, "covers": [], "audience": audience, "part": 0, "parts": 1,
        "destination": {"surface": "telegram", "conversation": "1:8", "message": null},
        "kind": "answer", "text": text, "created_at": 0,
        "state": {"state": "published", "message": "1", "at": 0}})
}

fn wrote(id: &str, author: &Value, text: &str, attachments: &Value) -> Value {
    json!({"id": id, "conversation": "1:8", "author": author, "surface": "telegram",
        "kind": {"kind": "text"}, "text": text, "attachments": attachments,
        "return_address": {"surface": "telegram", "conversation": "1:8", "message": null},
        "audience": {"kind": "everyone"}, "obligation": null, "refers_to": null,
        "receipts": {"reception": 1, "incorporation": null, "publication": null},
        "consultation": null, "phase": {"phase": "answered"}, "attempts": [], "dedup": null})
}

fn human() -> Value {
    json!({"kind": "human", "id": "100"})
}

fn page(door: &mut Door, ask: &Value) -> StreamPage {
    match door.answer(&serde_json::from_value(ask.clone()).unwrap()) {
        Ok(Answer::Page(page)) => *page,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_page_has_the_words_of_each_core_and_where_they_are_seen() {
    let mut being = Being::new();
    let everyone = json!({"kind": "everyone"});
    let long = "é".repeat(LONG);
    being.keeps("original", &wrote("o-1", &human(), "Hola", &json!([])));
    being.keeps("delivery", &said("d-1", &everyone, &long));
    being.row(3, "original", "1:8", Some(("original", "o-1")));
    let was = json!({"cut": true, "chars": 7, "kind": "answer"});
    being.linked(5, "reply", "1:9", Some(("delivery", "d-1")), None, &was);
    being.row(6, "status", "1:8", None);
    let mut door = being.door();

    let all = page(
        &mut door,
        &json!({"operation": "stream.events", "before": 0}),
    );
    assert_eq!((all.after, all.before, all.more), (6, Some(3), false));
    assert_eq!(all.earlier, Some(false));
    let [asked, answer, status] = all.items.as_slice() else {
        panic!("{all:?}")
    };
    assert_eq!(asked.text.as_deref(), Some("Hola"));
    assert_eq!(asked.topic.as_ref().map(|t| t.0.as_str()), Some("topic-8"));
    assert_eq!(asked.session_id, Some(5));
    // the words are of another core than where it is seen
    assert_eq!(answer.text.as_ref(), Some(&long));
    assert_eq!((answer.topic.as_ref(), answer.session_id), (None, None));
    let doc = answer.doc.as_ref().unwrap();
    assert_eq!(
        Value::from(doc.clone()),
        json!({"kind": "answer", "chars": LONG})
    );
    assert_eq!(status.text, None);

    let ask = json!({"operation": "stream.events", "before": 6, "topic": "topic-8"});
    let of_one = page(&mut door, &ask);
    assert_eq!(of_one.items.iter().map(|i| i.seq).collect::<Vec<_>>(), [3]);
    assert!(of_one.more);
    let later = page(
        &mut door,
        &json!({"operation": "stream.events", "after": 5}),
    );
    assert_eq!((later.after, later.before, later.earlier), (6, None, None));
    let text = door.answer(&Ask::Text { seq: 5 });
    assert!(matches!(text, Ok(Answer::Text(t)) if t.text == long));
}

#[test]
fn what_is_not_kept_is_said_and_what_cannot_be_read_is_an_error() {
    let mut being = Being::new();
    being.row(1, "reply", "1:8", Some(("delivery", "d-none")));
    let mut door = being.door();
    let ask = json!({"operation": "stream.events", "after": 0});
    let all = page(&mut door, &ask);
    assert_eq!(all.items[0].text, None);
    assert_eq!(all.items[0].doc.as_ref().unwrap()["gone"], true);
    let text = door.answer(&Ask::Text { seq: 1 });
    assert!(matches!(text, Err(Refusal::Gone)));
    assert!(matches!(
        door.answer(&Ask::Text { seq: 2 }),
        Err(Refusal::Unknown)
    ));

    being.keeps(
        "delivery",
        &json!({"id": "d-none", "text": "of a later release"}),
    );
    let events = serde_json::from_value(ask).unwrap();
    assert!(matches!(door.answer(&events), Err(Refusal::Unavailable(_))));
}

/// Its entry writes `human` of whoever wrote in a group, and a document may not be
/// there any more. What is not of the person never comes as theirs.
#[test]
fn a_row_is_of_the_person_only_where_its_document_is() {
    let mut being = Being::new();
    let wrote = |id: &str, author: Value| wrote(id, &author, "Hola", &json!([]));
    let mut mention = wrote("o-5", human());
    mention["surface"] = "matrix".into();
    mention["dedup"] = "tribu:1".into();
    let mut presumed = wrote("o-6", human());
    presumed["envelope"] = json!({"chat_type": null, "raw": null, "author": "presumed"});
    for (seq, doc) in [
        (1, wrote("o-1", human())),
        (2, wrote("o-2", json!({"kind": "human", "id": "999"}))),
        (3, wrote("o-3", json!({"kind": "module", "name": "goal"}))),
        (5, mention),
        (6, presumed),
    ] {
        being.keeps("original", &doc);
        let words = Some(("original", doc["id"].as_str().unwrap()));
        being.linked(
            seq,
            "original",
            "1:8",
            words,
            None,
            &json!({"role": "human"}),
        );
    }
    let gone = Some(("original", "o-none"));
    being.linked(4, "original", "1:8", gone, None, &json!({"role": "human"}));
    let authored = json!({"role": "authored"});
    being.linked(
        7,
        "original",
        "1:8",
        Some(("original", "o-3")),
        None,
        &authored,
    );
    let all = page(
        &mut being.door(),
        &json!({"operation": "stream.events", "before": 0}),
    );
    let who = |doc: &Map<String, Value>| {
        let of = |name| Some(doc.get(name)?.as_str()?.to_owned());
        (of("role").unwrap(), of("author"))
    };
    let all: Vec<_> = (all.items.iter())
        .map(|i| who(i.doc.as_ref().unwrap()))
        .collect();
    let peer = |name: &str| ("peer".to_owned(), Some(name.to_owned()));
    let expected = [
        ("human".to_owned(), None),
        peer("another person"),
        peer("goal"),
        peer("author unknown"),
        peer("tribe-member"),
        peer("author unknown"),
        ("authored".to_owned(), None),
    ];
    assert_eq!(all, expected);
}

/// That a row points to it is no permission.
#[test]
fn nothing_said_to_another_is_given() {
    let mut being = Being::new();
    for (n, audience) in [
        (1, json!({"kind": "human", "id": "200"})),
        (2, json!({"kind": "conversation", "id": "1:9"})),
        (3, json!({"kind": "human", "id": "100"})),
    ] {
        let id = format!("d-{n}");
        being.keeps("delivery", &said(&id, &audience, "It is for one"));
        being.row(n, "reply", "1:8", Some(("delivery", &id)));
    }
    let all = page(
        &mut being.door(),
        &json!({"operation": "stream.events", "after": 0}),
    );
    let texts: Vec<_> = all.items.iter().map(|i| i.text.as_deref()).collect();
    assert_eq!(texts, [None, None, Some("It is for one")]);
}

#[test]
fn a_message_of_a_batch_is_read_alone() {
    let mut being = Being::new();
    let offers = json!({"schema": "daimon.heartbeat-batch/v1", "offers": [
        {"key": "matrix-inbox:m1", "source": {"text": "One", "author": {"being_ref": "b"}}},
        {"key": "matrix-inbox:m2", "source": {"text": "Two", "author": {"being_ref": "c"}}}]});
    let batch = format!("Mail\n\n{offers:#}");
    let author = json!({"kind": "module", "name": daimon_core::model::PEER_MESSAGES});
    being.keeps("original", &wrote("o-1", &author, &batch, &json!([])));
    let at = Some(("original", "o-1"));
    being.linked(1, "original", "1:8", at, Some("m2"), &json!({}));
    being.linked(2, "original", "1:8", at, Some("m3"), &json!({}));
    let all = page(
        &mut being.door(),
        &json!({"operation": "stream.events", "after": 0}),
    );
    let texts: Vec<_> = all.items.iter().map(|i| i.text.as_deref()).collect();
    assert_eq!(texts, [Some("Two"), None]);
}

#[test]
fn a_document_kept_apart_is_read_unless_an_earlier_release_wrote_it_since() {
    let mut being = Being::new();
    being.keeps(
        "project_original",
        &wrote("o-1", &human(), "apart", &json!([])),
    );
    being.row(1, "original", "1:8", Some(("original", "o-1")));
    let mut door = being.door();
    let text = |door: &mut Door| match door.answer(&Ask::Text { seq: 1 }) {
        Ok(Answer::Text(t)) => t.text,
        other => panic!("{other:?}"),
    };
    assert_eq!(text(&mut door), "apart");
    being.keeps("original", &wrote("o-1", &human(), "since", &json!([])));
    assert_eq!(text(&mut door), "since");
}

#[test]
fn the_past_is_read_unless_the_core_has_that_document() {
    let mut being = Being::new();
    let path = being.dir.path().join("beside.bin");
    std::fs::write(&path, b"beside").unwrap();
    let digest = digest_of(b"beside".as_slice()).unwrap().0;
    let file = json!([{"name": "b", "media_type": "text/plain", "bytes": 6,
        "digest": digest, "kept_at": path}]);
    being.keeps("past_original", &wrote("o-1", &human(), "", &file));
    being.keeps("past_delivery", &said("d-1", &human(), "old"));
    let sha = digest.trim_start_matches("sha256:");
    let links = json!({"files": [{"name": "b", "media_type": "text/plain", "bytes": 6,
        "sha256": sha}]});
    let at = Some(("original", "o-1"));
    being.linked(1, "original", "1:8", at, None, &links);
    being.row(2, "reply", "1:8", Some(("delivery", "d-1")));
    let mut door = being.door();
    assert_eq!(door.file(1, sha).unwrap().1, b"beside");
    let text = |door: &mut Door| match door.answer(&Ask::Text { seq: 2 }) {
        Ok(Answer::Text(t)) => t.text,
        other => panic!("{other:?}"),
    };
    assert_eq!(text(&mut door), "old");
    being.keeps("delivery", &said("d-1", &human(), "its own"));
    assert_eq!(text(&mut door), "its own");
}

#[test]
fn a_file_is_the_one_that_its_event_names() {
    let mut being = Being::new();
    let of = |body: &[u8]| digest_of(body).unwrap().0;
    let (kept, beside) = (of(b"kept"), of(b"beside"));
    let path = being.dir.path().join("beside.bin");
    std::fs::write(&path, b"beside").unwrap();
    let files = json!([
        {"name": "a", "media_type": "text/plain", "bytes": 4, "digest": kept},
        {"name": "b", "media_type": "text/plain", "bytes": 6, "digest": beside, "kept_at": path}]);
    being.keeps("original", &wrote("o-1", &human(), "Two files", &files));
    let sql = "INSERT INTO files(digest,body) VALUES(?1,?2)";
    being
        .core
        .execute(sql, (&kept, b"kept".as_slice()))
        .unwrap();
    let bare = |d: &str| d.trim_start_matches("sha256:").to_owned();
    let (kept, beside) = (bare(&kept), bare(&beside));
    let said = json!({"files": [
        {"name": "a", "media_type": "text/plain", "bytes": 4, "sha256": kept},
        {"name": "b", "media_type": "text/plain", "bytes": 6, "sha256": beside}]});
    let at = Some(("original", "o-1"));
    being.linked(1, "original", "1:8", at, None, &said);
    being.row(2, "original", "1:8", at);
    let mut door = being.door();
    assert_eq!(door.file(1, &kept).unwrap().1, b"kept");
    assert_eq!(door.file(1, &beside).unwrap().1, b"beside");
    assert_eq!(door.file(1, &"0".repeat(64)).unwrap_err(), Refusal::Unknown);
    assert_eq!(door.file(2, &kept).unwrap_err(), Refusal::Unknown);
    std::fs::write(&path, b"others").unwrap();
    assert_eq!(door.file(1, &beside).unwrap_err(), Refusal::Gone);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(door.file(1, &beside).unwrap_err(), Refusal::Gone);
}

/// The core let go of it once it was sent, and the 30 days are over.
#[test]
fn a_file_that_a_row_names_is_given_from_where_it_is_kept_for_as_long_as_its_row() {
    use daimon_engine_flag::{
        FlagStore, gateway_files, keep_gateway_file, kept_files, stage_gateway_file,
    };
    let mut being = Being::new();
    let store = being.dir.path().join("flag.sqlite");
    let flags = FlagStore::open(&store).unwrap();
    let mut shas = Vec::new();
    for (seq, body, named) in [(1, b"named", true), (2, b"other", false)] {
        let sha = stage_gateway_file(&store, body).unwrap();
        if named {
            assert!(keep_gateway_file(&store, &sha).unwrap());
        }
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 24 * 3600);
        std::fs::File::open(gateway_files(&store).join(&sha))
            .and_then(|f| f.set_modified(old))
            .unwrap();
        let id = format!("d-{seq}");
        let mut sent = said(&id, &human(), "");
        sent["file"] = json!({"path": "r", "name": "r", "media_type": "text/plain", "bytes": 5,
            "digest": format!("sha256:{sha}")});
        being.keeps("delivery", &sent);
        let links = json!({"files": [{"name": "r", "media_type": "text/plain", "bytes": 5,
            "sha256": sha}]});
        being.linked(seq, "reply", "1:8", Some(("delivery", &id)), None, &links);
        shas.push(sha);
    }
    flags.bound_gateway_files(&store).unwrap();
    let mut door = Door::at(&being.dir.path().join(FILE), "100", Some(store.clone())).unwrap();
    assert_eq!(door.file(1, &shas[0]).unwrap().1, b"named");
    assert_eq!(door.file(2, &shas[1]).unwrap_err(), Refusal::Gone);
    // How much they take, and which of them no row names.
    for body in [&b"of no row"[..], b"of the old store"] {
        let sha = stage_gateway_file(&store, body).unwrap();
        assert!(keep_gateway_file(&store, &sha).unwrap());
        shas.push(sha);
    }
    let old = Connection::open(being.dir.path().join("telegram.sqlite3")).unwrap();
    old.execute_batch("CREATE TABLE integrator_stream(doc TEXT)")
        .unwrap();
    let doc = json!({"files": [{"sha256": shas[3]}]}).to_string();
    old.execute("INSERT INTO integrator_stream VALUES(?1)", [doc])
        .unwrap();
    let config: Config = serde_json::from_value(json!({
        "person": "100", "index": being.dir.path().join(FILE), "files": store}))
    .unwrap();
    let told = crate::files(&config, true).unwrap();
    let all = (told.files, told.bytes, told.not_named, told.not_named_bytes);
    assert_eq!(all, (3, 30, 1, 9));
    assert_eq!(told.let_go, 0, "its row may be to come: it is of this hour");
    assert!(kept_files(&store).join(&shas[2]).exists());
}

#[test]
fn what_is_not_asked_as_the_contract_says_is_refused() {
    let being = Being::new();
    let mut door = being.door();
    for ask in [
        json!({"after": -1}),
        json!({"before": -1}),
        json!({"after": 1, "before": 1}),
        json!({"topic": "topic-8"}),
        json!({"before": 0, "topic": "none"}),
        json!({"instructions": []}),
        json!({"instructions": ["i"], "after": 1}),
    ] {
        let mut ask = ask;
        ask["operation"] = "stream.events".into();
        let refused = door.answer(&serde_json::from_value(ask.clone()).unwrap());
        assert!(matches!(refused, Err(Refusal::Invalid)), "{ask}");
    }
    let ask = json!({"operation": "stream.events", "instructions": ["i"]});
    let standing = door.answer(&serde_json::from_value(ask).unwrap());
    assert!(matches!(standing, Ok(Answer::Standing(s)) if s.instructions.0.is_empty()));
}

/// The old Gateway sent a long answer in parts, and its row names the first.
#[test]
fn what_went_out_in_parts_is_read_whole_and_a_part_with_its_own_row_alone() {
    let mut being = Being::new();
    let everyone = json!({"kind": "everyone"});
    let part = |id: &str, n: u32, audience: &Value, text: &str| {
        let mut it = said(id, audience, text);
        (it["part"], it["parts"]) = (n.into(), 3.into());
        being.keeps("delivery", &it);
    };
    for (n, text) in ["One\n", "two", " three"].into_iter().enumerate() {
        let n = u32::try_from(n).unwrap();
        part(&format!("d-pub7-{n}"), n, &everyone, text);
        part(&format!("d-int-x-{n}"), n, &everyone, text);
        part(&format!("d-e000000000{n}-0"), n, &everyone, text);
    }
    // one that is not for this person adds nothing, and one that is gone neither
    part("d-pub8-0", 0, &everyone, "Mine");
    part("d-pub8-1", 1, &json!({"kind": "human", "id": "7"}), " not");
    for (seq, id) in [
        (1, "d-pub7-0"),
        (2, "d-int-x-0"),
        (3, "d-e0000000000-0"),
        (4, "d-pub8-0"),
    ] {
        let answer = json!({"kind": "answer"});
        being.linked(seq, "reply", "1:8", Some(("delivery", id)), None, &answer);
    }
    let mut door = being.door();
    let ask = json!({"operation": "stream.events", "before": 0});
    let all = page(&mut door, &ask).items;
    let texts: Vec<_> = all.iter().map(|i| i.text.as_deref().unwrap()).collect();
    assert_eq!(texts, ["One\ntwo three", "One\ntwo three", "One\n", "Mine"]);
    assert_eq!(door.text(1).unwrap().text, "One\ntwo three");
    assert_eq!(door.aloud(1).unwrap(), "One\ntwo three");
}

/// What was answered before there were cores is read aloud too, when it is asked
/// for: not what was internal there, a notice or what was only published.
#[tokio::test]
async fn an_answer_of_before_the_cores_is_read_aloud() {
    let mut being = Being::new();
    being.keeps("delivery", &said("d-1", &human(), "Said before"));
    for (seq, source, links, read) in [
        (1, "turns", json!({"local_turn": 7}), true),
        (
            2,
            "interaction_native_messages",
            json!({"internal": false}),
            true,
        ),
        (3, "interaction_results", json!({}), true),
        (
            4,
            "interaction_native_messages",
            json!({"internal": true}),
            false,
        ),
        (5, "turns", json!({"kind": "notice"}), false),
        (6, "topic_publications", json!({}), false),
    ] {
        being.told_by(
            source,
            seq,
            "reply",
            "1:8",
            Some(("delivery", "d-1")),
            None,
            &links,
        );
        let said = being.door().aloud(seq);
        assert_eq!(
            said.is_ok_and(|t| t == "Said before"),
            read,
            "{source} {links}"
        );
    }
}

/// One of before, with no core: who made the index again says where it would be.
#[tokio::test]
async fn a_conversation_with_no_store_is_in_the_list_and_its_page_is_empty() {
    let mut being = Being::new();
    being.keeps("original", &wrote("o-1", &human(), "Hola", &json!([])));
    being.row(1, "original", "1:8", Some(("original", "o-1")));
    let store = being.dir.path().join("history-as-text/1_9.sqlite");
    let old = Conversation {
        id: "1:9".into(),
        topic: Some("topic-9".into()),
        session: Some(9),
        store: store.clone(),
        name: "Of before".into(),
        status: None,
    };
    being.index.know_all(&[old]).unwrap();
    let mut door = being.door();
    let all = list(None, true, false, door.topics(false).unwrap()).await;
    let [_, it] = &all.sessions[..] else {
        panic!("{:?}", all.sessions)
    };
    assert_eq!((&*it.id.0, &*it.title), ("topic-9", "Of before"));
    assert_eq!((&*it.execution, it.last_activity_at), ("unknown", None));
    let ask = json!({"operation": "stream.events", "before": 0, "topic": "topic-9"});
    let its = page(&mut door, &ask);
    assert!(its.items.is_empty() && its.earlier == Some(false));
    // nor does it hold the others
    let ask = json!({"operation": "stream.events", "after": 0});
    assert_eq!(page(&mut door, &ask).items.len(), 1);
    assert!(!store.exists() && !store.parent().unwrap().exists());
}
