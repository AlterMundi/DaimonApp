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
    Owed::new(id.into(), since)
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
    copies.kept.owed[0].to = Some(17);
    copies.kept.owed[0].heading = Some("Person".into());
    copies.save();
    let again = Copies::open(&config, 45);
    let left: Vec<_> = (again.kept.owed.iter())
        .map(|o| (o.id.as_str(), o.at, o.to, o.heading.as_deref()))
        .collect();
    let went = ("o-0000000041", 17, None, Some("Person"));
    assert_eq!(left, [went, ("d-0000000042", 0, None, None)]);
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

/// Review of #2158, case 1: what a delivery says is for whoever wrote what it
/// answers or what its turn began with, never guessed from an empty list. Nor
/// is anything copied for one person alone, or before the app has it.
#[test]
fn only_what_is_for_everyone_and_of_the_paired_person_is_copied() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path());
    let store = daimon_core::Store::open(&dir.path().join("core.sqlite")).unwrap();
    let mut core = Core::open(store, crate::core_config(&config), Timestamp::now()).unwrap();
    crate::prepare(&mut core, &config, None).unwrap();
    let kept = Kept::from_here("100:8", core.sequence());
    let person = human(&config);
    let alone = Audience::Human {
        id: HumanId::new("100"),
    };
    let write = |core: &mut Core, by: &str, audience: &Audience, n: u32| {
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
    write(&mut core, "100", &Audience::Everyone, 1);
    write(&mut core, "100", &alone, 2);
    write(&mut core, "200", &Audience::Everyone, 3);
    let id = |core: &Core, n: u32| {
        let text = format!("message {n}");
        let mut all = core.originals();
        all.find(|o| o.text == text).unwrap().id.clone()
    };
    assert_eq!(found(&core, &kept, &person).0, [id(&core, 1).0]);
    let delivery = |core: &Core, covers: &[u32], audience: &Audience, more: Value| {
        let covers: Vec<_> = covers.iter().map(|n| id(core, *n)).collect();
        let mut d = json!({
            "id": "d-0000000099", "conversation": "100:8", "turn": null, "covers": covers,
            "destination": {"surface": "web", "conversation": "100:1", "message": "m1"},
            "audience": audience, "part": 0, "parts": 1, "kind": "answer", "text": "x",
            "state": {"state": "published", "message": "r", "at": 1}, "created_at": u64::MAX / 2
        });
        let into = d.as_object_mut().unwrap();
        into.extend(more.as_object().unwrap().clone());
        serde_json::from_value::<Delivery>(d).unwrap()
    };
    let copied = |core: &Core, covers: &[u32], audience: &Audience, more: Value| {
        let d = delivery(core, covers, audience, more);
        matches!(verdict(core, &d, &person), Verdict::Copy)
    };
    let all = Audience::Everyone;
    assert!(copied(&core, &[1], &all, json!({})));
    assert!(!copied(&core, &[2], &alone, json!({})));
    assert!(!copied(&core, &[3], &all, json!({})), "to somebody else");
    assert!(copied(&core, &[1, 3], &all, json!({})), "to both");
    let unknown = json!({"turn": "t-1", "late": "l1"});
    assert!(!copied(&core, &[], &all, unknown), "of a turn not known");
    let pending = json!({"state": {"state": "pending"}});
    let d = delivery(&core, &[1], &all, pending);
    assert!(matches!(verdict(&core, &d, &person), Verdict::Wait));
    // What nobody asked for goes to whoever wrote last.
    assert!(!copied(&core, &[], &all, json!({})), "200 wrote last");
    write(&mut core, "100", &Audience::Everyone, 4);
    assert!(copied(&core, &[], &all, json!({})));
    let command = json!({"kind": "notice"});
    assert!(!copied(&core, &[], &all, command), "a command's answer");
}

/// The next message of what is owed, and how it is owed after it.
fn next(core: &Core, o: &Owed, kept: &Kept, config: &Config, who: &str) -> Option<(Copy, Owed)> {
    match message(core, o, kept, &human(config), Some(who)) {
        Next::Is(copy, mut owed) => {
            owed.went();
            Some((*copy, owed))
        }
        _ => None,
    }
}

/// Review of #2158, cases 5 and 6: what the person wrote is whole, whatever
/// it looks like and whatever their name is meanwhile; only what the door
/// itself wrote before it is not shown.
#[test]
fn what_the_person_wrote_is_there_once_and_whole() {
    let line = "[The person marked a point on paper.]";
    let long = format!(
        "{}BCDEFGHIJKLMNOPQRSTUVWXYZ{}",
        "a".repeat(4050),
        "z".repeat(4400)
    );
    let point = json!([{"name": "a\nb.png", "unread": "gone",
        "point": {"x": 1, "y": 2, "width": 3, "height": 4}}]);
    let quoted = format!("{line}\nSegunda parte");
    for (files, text, shown) in [
        (json!([]), quoted.clone(), quoted.clone()),
        (json!([]), long.clone(), long),
        (
            point.clone(),
            quoted.clone(),
            format!("[A file came with this message and was not read: a\nb.png: gone.]\n{quoted}"),
        ),
        (
            point,
            String::new(),
            "[A file came with this message and was not read: a\nb.png: gone.]".into(),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path());
        let store = daimon_core::Store::open(&dir.path().join("core.sqlite")).unwrap();
        let mut core = Core::open(store, crate::core_config(&config), Timestamp::now()).unwrap();
        crate::prepare(&mut core, &config, None).unwrap();
        let kept = Kept::from_here("100:8", core.sequence());
        let said = json!({"client_id": "c", "text": text, "files": files, "author": "100",
            "return": {"surface": "web", "conversation": "100:1", "message": "c"}});
        let crate::ingress::Item::Original(o) = crate::ingress::web(&config, &said) else {
            panic!("no original");
        };
        core.receive(Timestamp::now(), *o).unwrap();
        let mut o = Owed::new(core.originals().next().unwrap().id.0.clone(), now());
        let mut read = String::new();
        for who in ["Person", "PersonChanged", "P", "A longer name than any"] {
            let Some((copy, left)) = next(&core, &o, &kept, &config, who) else {
                break;
            };
            read.push_str(&copy.delivery.text);
            o = left;
            assert_eq!(copy.last, next(&core, &o, &kept, &config, who).is_none());
        }
        assert_eq!(read, format!("Person · DaimonApp\n{shown}"));
    }
}
