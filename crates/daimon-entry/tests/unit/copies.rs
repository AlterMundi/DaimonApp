use super::*;
use daimon_core::engine::Incoming;
use daimon_core::ids::{ConversationId, HumanId};
use serde_json::json;

fn config(dir: &Path) -> Config {
    serde_json::from_value(json!({
        "dir": dir, "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
        "flag_store": dir.join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
        "status": "127.0.0.1:0", "ready_file": dir.join("ready"),
        "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap()
}

fn owed(id: &str, since: u64) -> Owed {
    Owed {
        id: id.into(),
        next: 0,
        sending: false,
        since,
    }
}

fn ready(dir: &Path, pid: u32) {
    std::fs::write(dir.join("ready"), json!({ "pid": pid }).to_string()).unwrap();
}

#[test]
fn what_was_on_its_way_counts_as_sent_and_the_rest_stays_owed() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path());
    let mut copies = Copies::open(&config, 40);
    assert_eq!((copies.kept.first, copies.kept.seen), (41, 40));
    copies.kept.owed = vec![owed("o-0000000041", now()), owed("d-0000000042", now())];
    copies.kept.owed[0].sending = true;
    copies.save();
    let again = Copies::open(&config, 45);
    let left: Vec<_> = (again.kept.owed.iter())
        .map(|o| (o.id.as_str(), o.next, o.sending))
        .collect();
    assert_eq!(
        left,
        [("o-0000000041", 1, false), ("d-0000000042", 0, false)]
    );
    // How far it had looked, not where the core is now.
    assert_eq!(again.kept.seen, 40);
}

#[test]
fn it_begins_again_after_another_release_or_a_store_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path());
    let kept = |pid: Option<u64>, of: &str| {
        let mut copies = Copies::open(&config, 40);
        copies.kept = Kept {
            pid,
            owed: vec![owed("o-0000000040", now())],
            ..Kept::from_here(of, 40)
        };
        copies.save();
    };
    let owes = |sequence| !Copies::open(&config, sequence).kept.owed.is_empty();
    ready(dir.path(), 7);
    kept(Some(7), "100:8");
    assert!(owes(50));
    std::fs::remove_file(dir.path().join("ready")).unwrap();
    assert!(owes(50), "no ready file names no other release");
    kept(Some(7), "100:8");
    ready(dir.path(), 8);
    assert!(!owes(50), "another process served since");
    kept(Some(8), "100:8");
    assert!(!owes(39), "the store is an earlier one");
    kept(Some(8), "100:9");
    assert!(!owes(50), "of another conversation");
    kept(Some(8), "100:8");
    std::fs::write(dir.path().join("copies.json"), "{").unwrap();
    assert!(!owes(50), "not whole");
}

#[test]
fn a_heading_uses_the_words_of_the_app() {
    let mut o: Original = serde_json::from_value(json!({
        "id": "o-1", "conversation": "100:8", "author": {"kind": "human", "id": "100"},
        "surface": "web", "kind": {"kind": "text"}, "text": "x", "attachments": [],
        "return_address": {"surface": "web", "conversation": "100:1", "message": null},
        "audience": {"kind": "everyone"}, "receipts": {"reception": 1},
        "obligation": null, "refers_to": null, "consultation": null,
        "phase": {"phase": "queued"}, "attempts": [], "dedup": null
    }))
    .unwrap_or_else(|e| panic!("{e}"));
    let mut said = |client: Value| {
        o.envelope = Some(
            serde_json::from_value(json!({"chat_type": null, "raw": null, "client": client}))
                .unwrap(),
        );
        heading(&o, Some("Person"))
    };
    let app = json!({"surface": "daimonapp", "device": "phone"});
    assert_eq!(said(app), "Person · DaimonApp (teléfono)");
    let web = json!({"surface": "daimonapp-web"});
    assert_eq!(said(web), "Person · DaimonApp web");
    let voice = json!({"surface": "voice", "device": "phone"});
    assert_eq!(said(voice), "Person · DaimonApp (teléfono) · voz");
    assert_eq!(said(Value::Null), "Person · DaimonApp");
    assert_eq!(heading(&o, None), "DaimonApp");
}

#[test]
fn the_marks_on_a_picture_are_for_the_model() {
    let mark = format!("{}a.png: x=1, y=2.]", crate::ingress::MARKED);
    assert_eq!(
        own_words(&format!("{mark}\n{mark}\nLook\nhere")),
        "Look\nhere"
    );
    assert_eq!(own_words(&mark), "");
    assert_eq!(own_words("Look"), "Look");
}

/// Nothing for one person alone, or said to somebody else alone, is copied:
/// neither what was written nor what was answered.
#[test]
fn only_what_is_for_everyone_and_of_the_paired_person_is_copied() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path());
    let store = daimon_core::Store::open(&dir.path().join("core.sqlite")).unwrap();
    let mut core = Core::open(store, crate::core_config(&config), Timestamp::now()).unwrap();
    crate::prepare(&mut core, &config, None).unwrap();
    let kept = Kept::from_here("100:8", core.sequence());
    let alone = Audience::Human {
        id: HumanId::new("100"),
    };
    let mut write = |by: &str, audience: &Audience, n: u32| {
        core.receive(
            Timestamp::now(),
            Incoming {
                conversation: ConversationId::new("100:8"),
                author: Author::Human {
                    id: HumanId::new(by),
                },
                surface: Surface::Web,
                kind: InputKind::Text,
                text: format!("message {n}"),
                attachments: Vec::new(),
                return_address: ReturnAddress {
                    surface: Surface::Web,
                    conversation: "100:1".into(),
                    message: Some(format!("m{n}")),
                },
                audience: audience.clone(),
                dedup: Some(format!("web:{n}")),
                envelope: None,
                wake: daimon_core::model::WakeClass::Evidence,
            },
        )
        .unwrap();
    };
    write("100", &Audience::Everyone, 1);
    write("100", &alone, 2);
    write("200", &Audience::Everyone, 3);
    let id = |n: u32| {
        let text = format!("message {n}");
        let mut all = core.originals();
        all.find(|o| o.text == text).unwrap().id.clone()
    };
    assert_eq!(found(&core, &kept, "100").0, [id(1).0]);
    let copied = |covers: &[u32], audience: &Audience| {
        let covers: Vec<_> = covers.iter().map(|n| id(*n)).collect();
        let d: Delivery = serde_json::from_value(json!({
            "id": "d-0000000099", "turn": "t-1", "covers": covers, "text": "x",
            "destination": {"surface": "web", "conversation": "100:1", "message": "m1"},
            "audience": audience, "part": 0, "parts": 1, "kind": "answer",
            "state": {"state": "pending"}, "created_at": 1
        }))
        .unwrap();
        matches!(verdict(&core, &d, "100", &kept), Verdict::Copy)
    };
    assert!(copied(&[1], &Audience::Everyone));
    assert!(!copied(&[2], &alone));
    assert!(!copied(&[3], &Audience::Everyone), "said to somebody else");
    assert!(copied(&[1, 3], &Audience::Everyone), "said to both");
    assert!(copied(&[], &Audience::Everyone), "asked by nobody");
}
