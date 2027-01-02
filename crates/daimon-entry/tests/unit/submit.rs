use std::sync::Mutex;

use daimon_core::model::{AuthorEvidence, InputKind};
use daimon_engine_flag::{Engine, FlagStore, IngressKind, Typed};

use super::*;
use crate::ingress::{self, Item};
use crate::media::Got;

const ID: &str = "3b1f0c2e-0000-4000-8000-000000000001";

struct Here {
    dir: tempfile::TempDir,
    config: Config,
    flag: Flag,
}

fn here() -> Here {
    let dir = tempfile::tempdir().unwrap();
    let config: Config = serde_json::from_value(json!({
        "dir": dir.path(), "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "A", "harness": "h"},
        "flag_store": dir.path().join("flag.sqlite"), "telegram": "http://127.0.0.1:1/bot",
        "status": "127.0.0.1:0", "ready_file": dir.path().join("ready"),
        "human": "100", "being": "b", "embodiment": "e",
    }))
    .unwrap();
    let mut store = FlagStore::open(&config.flag_store).unwrap();
    let key = ConversationKey::new("100:8");
    store.assign(&key, Engine::New, 1).unwrap();
    crate::releases::installed(dir.path(), &[("core-b", true)]);
    Here {
        dir,
        config,
        flag: Flag(Mutex::new(store)),
    }
}

fn said(more: &Value) -> Submission {
    let mut it = json!({"to": "100:8", "id": ID, "person": "100", "text": "Hello",
        "client": {"surface": "daimonapp", "device": "phone"}, "grant": "g1",
        "given_ago_ms": 1000});
    for (k, v) in more.as_object().into_iter().flatten() {
        it[k] = v.clone();
    }
    if it["is"].is_null() {
        // as the door reads it
        let all = it["typed"].as_str().or(it["text"].as_str()).unwrap();
        let plain = it["recording"].is_null() && it["files"].is_null();
        it["is"] = json!(Typed::read(all, plain).is());
    }
    serde_json::from_value(it).unwrap()
}

impl Here {
    fn gives(&self, more: &Value) -> Result<Value, String> {
        self.takes(more, false)
    }

    fn takes(&self, more: &Value, general: bool) -> Result<Value, String> {
        let door = json!({"unit": "door.service"});
        let releases = self.dir.path().join("releases");
        keep(
            &self.config,
            &self.flag,
            &said(more),
            general,
            &door,
            &releases,
        )
    }

    fn journal(&self) -> Vec<daimon_engine_flag::JournalEntry> {
        let key = ConversationKey::new("100:8");
        self.flag.with(|s| s.journal(&key)).unwrap().unwrap()
    }
}

/// While a conversation may go back to a release that does not know it, nothing is
/// taken, and the person is told which one it is.
#[test]
fn nothing_is_taken_while_an_earlier_release_may_have_it() {
    let here = here();
    crate::releases::installed(here.dir.path(), &[("core-a", false)]);
    for more in [json!({}), json!({"text": "/stop"})] {
        let no = here.gives(&more).unwrap_err();
        assert!(
            no.contains("core-a") && no.contains("nothing was written"),
            "{no}"
        );
    }
    assert!(here.journal().is_empty());
    std::fs::remove_dir_all(here.dir.path().join("releases/core-a")).unwrap();
    assert_eq!(here.gives(&json!({})), Ok(json!({ "submitted": ID })));
}

#[test]
fn what_the_person_wrote_is_one_original_of_theirs_that_says_how_it_came() {
    let here = here();
    let done = json!({ "submitted": ID });
    assert_eq!(here.gives(&json!({})), Ok(done.clone()));
    // the same again, later and from another device, is the same one
    let again = json!({"grant": "g2", "given_ago_ms": 90_000, "client": null, "to": "100:8"});
    assert_eq!(here.gives(&again), Ok(done));
    // another one under its identity is not
    let other = here.gives(&json!({"text": "Bye"}));
    assert_eq!(other, Err("another one has this identity".into()));
    let all = here.journal();
    assert_eq!(all.len(), 1);

    let Item::Original(it) = ingress::item(&here.config, &all[0]) else {
        panic!("{:?}", all[0].payload)
    };
    assert!(matches!(&it.author, daimon_core::model::Author::Human { id } if id.0 == "100"));
    assert_eq!((it.text.as_str(), it.kind), ("Hello", InputKind::Text));
    assert_eq!(it.dedup.as_deref(), Some(format!("door:{ID}").as_str()));
    assert!(asked_here(&it.return_address));
    // the app shows what is answered there, in the conversation itself and in any
    assert!(it.return_address.shows("100:8") && it.return_address.shows("100:9"));
    let envelope = it.envelope.unwrap();
    assert_eq!(envelope.author, Some(AuthorEvidence::Carried));
    assert_eq!(envelope.raw["grant"], "g1");
    assert_eq!(envelope.raw["channel"], "app");
    assert_eq!(envelope.raw["received_by"], "100:8");
    assert_eq!(envelope.raw["door"]["unit"], "door.service");
    assert_eq!(envelope.client.unwrap().surface, "daimonapp");
}

#[test]
fn what_is_not_the_persons_or_is_not_whole_is_not_taken() {
    let here = here();
    let long = "a".repeat(WORDS + 1);
    for more in [
        json!({"to": "100:9"}),
        json!({"person": "101"}),
        json!({"id": "x"}),
        json!({"grant": ""}),
        json!({"text": "  "}),
        json!({"text": long}),
        json!({"files": [{"name": "a", "media_type": "b", "sha256": "../x"}]}),
    ] {
        assert!(here.gives(&more).is_err(), "{more}");
    }
    assert_eq!(here.journal(), []);
    // and who says more than the door does, or less, is not read
    for it in [json!({"to": "100:8", "author": "100"}), json!(1), json!({})] {
        assert!(Submission::deserialize(&it).is_err(), "{it}");
    }
}

#[test]
fn an_order_that_waited_is_not_given_and_one_that_was_taken_is_said_again() {
    let here = here();
    let late = |id: &str, text: &str, ago: u64| {
        let id = format!("3b1f0c2e-0000-4000-8000-00000000000{id}");
        here.gives(&json!({"id": id, "text": text, "given_ago_ms": ago}))
    };
    assert!(late("1", "/stop", ORDERS + 1).is_err());
    assert!(late("2", "/stop", 0).is_ok());
    assert!(late("2", "/stop", ORDERS + 1).is_ok());
    // words alone may be read as one: they are not given either
    assert!(late("3", "stop it", ORDERS + 1).is_err());
    assert!(late("3", "stop it", ORDERS).is_ok());
    // what has a file, or was said aloud, is given whenever it comes
    let file = json!({"name": "a", "media_type": "text/plain", "sha256": "a".repeat(64)});
    let more = |id: &str, more: Value| {
        let mut it = json!({"id": format!("3b1f0c2e-0000-4000-8000-00000000000{id}"),
            "given_ago_ms": 600_000});
        it.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        here.gives(&it)
    };
    assert!(more("4", json!({"files": [file]})).is_ok());
    assert!(more("5", json!({"text": "", "recording": file})).is_ok());
    // an app that does not say when: its words are, an order is not
    assert!(more("6", json!({"given_ago_ms": null})).is_ok());
    assert!(more("7", json!({"given_ago_ms": null, "text": "/stop"})).is_err());
    let all = here.journal();
    let stops = all.iter().filter(|one| one.is_stop()).count();
    // in time, those words are one too
    assert_eq!((all.len(), stops), (5, 2));
}

/// What the Gateway writes of an order, this writes: who serves the conversation
/// takes it, and its model never reads it.
#[test]
fn an_order_is_written_as_what_it_is_and_not_as_words() {
    let here = here();
    let key = ConversationKey::new("100:8");
    let store = here.flag.with(|s| s.register_entry(&key, "A", 1));
    store.unwrap().unwrap();
    let mut n = 0;
    let mut gives = |more: Value| {
        n += 1;
        let mut it = json!({ "id": format!("3b1f0c2e-0000-4000-8000-00000000001{n}") });
        let its = it.as_object_mut().unwrap();
        its.extend(more.as_object().unwrap().clone());
        here.gives(&it).unwrap();
    };
    gives(json!({"text": "pará"}));
    gives(json!({"text": "/resume", "typed": "#A /resume"}));
    gives(json!({"text": "/status"}));
    gives(json!({"text": "/goal go on", "chosen": "session:a"}));
    // and also where they chose none
    gives(json!({"text": "/goal go on"}));
    gives(json!({"text": "/nothing of ours"}));
    let all: Vec<_> = (here.journal().iter())
        .map(|e| (e.kind, e.payload["op"].clone(), e.payload["typed"].clone()))
        .collect();
    let control = IngressKind::Control;
    assert_eq!(
        all,
        [
            (control, json!("stop"), json!("pará")),
            (control, json!("resume"), json!("#A /resume")),
        ]
    );
    assert!(here.journal().iter().all(|e| e.payload["author"] == 100));
    let commands = here.flag.with(|s| s.commands(&key)).unwrap().unwrap();
    let commands: Vec<_> = (commands.iter())
        .map(|e| (e.payload["command"].clone(), e.payload["args"].clone()))
        .collect();
    assert_eq!(
        commands,
        [
            (json!("/status"), json!("")),
            (json!("/goal"), json!("go on")),
            (json!("/goal"), json!("go on")),
            (json!("/nothing"), json!("of ours")),
        ]
    );
    // no model reads any of them: one that it does not have is answered
    let all = here.flag.with(|s| s.commands(&key)).unwrap().unwrap();
    let items: Vec<_> = (all.iter())
        .map(|e| ingress::item(&here.config, e))
        .collect();
    assert!(matches!(
        items[..],
        [
            Item::Status { .. },
            Item::Goal { .. },
            Item::Goal { .. },
            Item::Tell(..)
        ]
    ));
    let stop = &here.journal()[0];
    assert!(matches!(ingress::item(&here.config, stop), Item::Control(op) if op == "stop"));
    // what it is, is what the door read, whatever its words look like
    let other = "3b1f0c2e-0000-4000-8000-000000000020";
    let it = json!({"id": other, "text": "/stop", "chosen": "session:a", "is": "words"});
    here.gives(&it).unwrap();
    let last = here.journal().pop().unwrap();
    assert_eq!((last.kind, last.is_stop()), (IngressKind::Human, false));
    let item = ingress::item(&here.config, &last);
    assert!(matches!(item, Item::Original(it) if it.text == "/stop"));
    let file = json!({"name": "a", "media_type": "text/plain", "sha256": "a".repeat(64)});
    for no in [
        json!({"text": "x", "is": {"control": "other"}}),
        json!({"text": "/stop", "files": [file], "is": {"control": "stop"}}),
    ] {
        assert!(here.gives(&no).is_err(), "{no}");
    }
    // what is of everything is of no one conversation
    for text in ["/stop all", "/resume all"] {
        assert!(here.gives(&json!({"text": text})).is_err(), "{text}");
    }
}

/// An identity is of one thing, for all the conversations of the being.
#[test]
fn another_thing_under_the_same_identity_is_refused_wherever_it_goes() {
    let file =
        |of: &str| json!({"name": "voice.wav", "media_type": "audio/wav", "sha256": of.repeat(64)});
    let (one, two) = (file("a"), file("b"));
    let text = json!({});
    let sound = json!({"text": "", "recording": one});
    let other = json!({"text": "", "recording": two});
    let there = json!({"to": "100:9", "chosen": "session:b"});
    let here_named = json!({"chosen": "session:a"});
    for (first, second) in [
        (&text, &sound),
        (&sound, &text),
        (&sound, &other),
        (&here_named, &there),
        (&there, &here_named),
        (&text, &json!({"text": "Hello", "files": [one]})),
    ] {
        let here = here();
        let done = Ok(json!({ "submitted": ID }));
        assert_eq!(here.takes(first, true), done, "{first}");
        assert_eq!(here.takes(first, true), done, "{first}");
        let no = here.takes(second, true);
        assert_eq!(no, Err("another one has this identity".into()), "{second}");
        let key = ConversationKey::new("100:9");
        let other = here.flag.with(|s| s.journal(&key)).unwrap().unwrap();
        assert_eq!(here.journal().len() + other.len(), 1);
    }
    // its words chose where it goes: said again it is the same, wherever that is now
    let here = here();
    let typed = json!({"to": "100:9", "text": "hola", "typed": "#Ratios hola"});
    assert!(here.takes(&typed, true).is_ok());
    let moved = json!({"text": "#Ratios hola"});
    assert!(here.takes(&moved, true).is_ok());
    assert_eq!(here.journal(), []);
}

/// What they said takes its place as it is, and is written down there.
#[test]
fn a_recording_is_read_by_who_writes_down_what_is_said() {
    let here = here();
    let sound = json!({"name": "voice.wav", "media_type": "audio/wav", "sha256": "a".repeat(64)});
    let both = json!({"recording": sound});
    assert!(here.gives(&both).is_err(), "words, or a recording");
    assert!(here.gives(&json!({"text": "", "recording": sound})).is_ok());
    let [one] = here.journal().try_into().unwrap();
    assert!(matches!(ingress::item(&here.config, &one), Item::Media(..)));
    // as an earlier release has it: what the person said, with its file
    let it = &one.payload;
    assert_eq!((&it["voice"], &it["files"][0]), (&json!(true), &sound));
    assert_eq!(it["text"], "");
}

/// Who asks is a process, and only the main one of the unit is the door.
#[test]
fn only_the_main_process_of_the_unit_is_the_door() {
    let (_one, two) = UnixStream::pair().unwrap();
    let peer = Peer::of(&two).unwrap();
    let me = std::process::id();
    assert_eq!(peer.pid(), Some(me));
    assert_eq!(peer.is(Some(me)), Ok(()));
    for main in [None, Some(0), Some(me + 1)] {
        assert!(peer.is(main).is_err(), "{main:?}");
    }
    // a conversation with no door takes nothing, nor one that says it wrong
    let here = here();
    let asks = || take(&here.config, &here.flag, &said(&json!({})), &peer);
    let none = Err("this conversation has no door for apps".into());
    assert_eq!(asks(), none);
    let file = here.config.dir.join(GIVEN);
    std::fs::write(&file, "{}").unwrap();
    assert!(asks().is_err());
    // nor from a unit that is not there
    std::fs::write(&file, r#"{"unit": "none-at-all-of-this.service"}"#).unwrap();
    assert!(asks().is_err());
    assert_eq!(here.journal(), []);
}

/// What is for one that sleeps goes to its own journal, by the general one.
#[test]
fn the_general_one_writes_in_the_journal_of_one_that_sleeps_and_keeps_nothing() {
    let here = here();
    let other = ConversationKey::new("100:9");
    let more = json!({"to": "100:9"});
    assert!(here.takes(&more, false).is_err(), "only the general one");
    for no in ["101:9", "100:x", "100"] {
        assert!(here.takes(&json!({ "to": no }), true).is_err(), "{no}");
    }
    let stays = |keys: &[String]| here.flag.with(|s| s.say_stays(keys)).unwrap().unwrap();
    stays(&["100:9".into()]);
    assert!(here.takes(&more, true).is_err(), "it is not opened");
    stays(&[]);
    assert_eq!(here.takes(&more, true), Ok(json!({ "submitted": ID })));
    assert_eq!(here.journal(), []);
    let its = here.flag.with(|s| s.journal(&other)).unwrap().unwrap();
    assert_eq!(its.len(), 1);
    assert_eq!(its[0].payload[DOOR]["received_by"], "100:8");
    assert_eq!(its[0].payload["return"]["conversation"], "app");
}

/// What they said beside what they wrote, and a file: one message with all of it, and each
/// thing as what it is.
#[test]
fn a_recording_with_words_and_files_is_one_message() {
    let here = here();
    let keeps = |bytes: &[u8]| {
        daimon_engine_flag::stage_gateway_file(&here.config.flag_store, bytes).unwrap()
    };
    let (sound, picture) = (keeps(b"sound"), keeps(b"picture"));
    let files = json!([
        {"name": "voice", "media_type": "audio/wav", "sha256": sound},
        {"name": "a.png", "media_type": "image/png", "sha256": picture, "point": {"x": 1, "y": 2, "width": 3, "height": 4}},
    ]);
    let client = json!({"surface": "daimonapp", "device": "phone", "spoken": sound});
    let both = json!({"text": "Look at this", "files": files, "client": client});
    assert!(here.gives(&both).is_ok());
    // said again by an app that does not mark it, it is the same
    assert!(
        here.gives(&json!({"text": "Look at this", "files": files}))
            .is_ok()
    );
    let [one] = here.journal().try_into().unwrap();
    let p = &one.payload;
    // as an earlier release reads it: a message with two files, and no voice
    assert_eq!(
        (&p["voice"], &p["recording"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(p["files"], files);

    let read = |got: Got| {
        let Item::Media(message, brought) = ingress::item(&here.config, &one) else {
            panic!("{p}")
        };
        assert!(
            message.attachments.is_empty(),
            "nothing is read at each look"
        );
        let (message, told) = ingress::finished(&here.config, p, *message, &brought, got);
        let message = message.unwrap();
        let names: Vec<_> = message.attachments.iter().map(|f| f.name.clone()).collect();
        (message, names, told.unwrap_or_default())
    };
    let (it, names, told) = read(Got::Speech("It hums".into(), None));
    assert_eq!(it.kind, InputKind::VoiceTranscript);
    let marks = it.envelope.as_ref().unwrap().marked.unwrap();
    assert!(it.text[..marks].contains("marked a point on a.png"));
    assert_eq!(
        it.text[marks..],
        *"Look at this\n\nTranscripción automática · Automatic voice transcript:\nIt hums"
    );
    assert_eq!((names, told), (vec!["a.png".to_owned()], String::new()));

    // not written down: nothing of it is lost, and the person is told
    let file = daimon_core::model::Attachment {
        name: "voice".into(),
        media_type: "audio/wav".into(),
        bytes: 5,
        digest: daimon_core::files::digest(b"sound"),
        kept_at: Some("/w/incoming/voice.wav".into()),
    };
    let why = "this entry has nobody to write it down".to_owned();
    let kept = Got::Kept {
        file: file.clone(),
        said: None,
        why: why.clone(),
    };
    for (got, as_sound) in [
        (kept, true),
        (Got::File(file), true),
        (Got::Nothing(why), false),
    ] {
        let (it, mut names, told) = read(got);
        names.sort();
        assert_eq!(names, ["a.png", "voice"]);
        assert!(it.text.contains("Look at this"), "{}", it.text);
        assert_ne!(it.kind, InputKind::VoiceTranscript);
        assert!(
            told.contains("No se pudo transcribir la grabación"),
            "{told}"
        );
        assert_eq!(told.contains("como audio"), as_sound, "{told}");
    }
}

/// Only the door says that a file is a recording of this message, and of a sound.
#[test]
fn a_file_that_is_not_the_recording_stays_a_file() {
    let here = here();
    let sha = daimon_engine_flag::stage_gateway_file(&here.config.flag_store, b"x").unwrap();
    for (media_type, spoken) in [("audio/wav", "f".repeat(64)), ("text/plain", sha.clone())] {
        let file = json!({"name": "x", "media_type": media_type, "sha256": sha});
        let p = json!({"client_id": ID, "author": 100, "text": "", "files": [file],
            "door": {"channel": "app"}, "client": {"surface": "daimonapp", "spoken": spoken}});
        let it = ingress::web(&here.config, &p);
        assert!(
            matches!(&it, Item::Original(i) if i.attachments.len() == 1),
            "{it:?}"
        );
    }
}
