use std::os::unix::net::UnixListener;
use std::sync::mpsc;

use super::*;

const ID: &str = "0190aaaa-0000-4000-8000-000000000001";

fn config() -> Config {
    Config {
        person: "100".into(),
        index: "/none".into(),
        main: Some("1:1".into()),
        listen: None,
        devices: None,
        accepts: None,
        files: Some("/none".into()),
        alerts: None,
        reads: None,
        state: None,
        sounds: None,
    }
}

fn phone() -> Device {
    phone_that(true)
}

/// A device whose person may, or may not, see the conversations.
fn phone_that(topics: bool) -> Device {
    Device {
        label: "A phone".into(),
        id: "g".repeat(64),
        person: "p".into(),
        kind: "phone".into(),
        authority: crate::Authority {
            origin: "https://h.example".into(),
            binding: "b".into(),
            human_ref: "human:1".into(),
            person: 100,
            gives: crate::Gives {
                topics,
                ..crate::Gives::default()
            },
        },
        token: "t".into(),
    }
}

fn known(id: &str) -> Conversation {
    Conversation {
        id: id.into(),
        topic: Some(format!("topic-{id}")),
        session: Some(1),
        store: "/none".into(),
        name: id.into(),
        status: None,
    }
}

fn original(more: Value) -> OriginalSubmit {
    let Value::Object(more) = more else {
        panic!("not an object")
    };
    OriginalSubmit {
        binding: binding(&config()),
        id: daimon_client::v1::OriginalId(ID.into()),
        text: "Hello".into(),
        client: None,
        given_ago_ms: Some(40),
        more,
    }
}

/// An entry that takes one thing and answers so.
fn entry(at: &Path, answer: &'static str) -> mpsc::Receiver<Value> {
    let listen = UnixListener::bind(at).unwrap();
    let (tell, told) = mpsc::channel();
    std::thread::spawn(move || {
        let (to, _) = listen.accept().unwrap();
        let mut line = String::new();
        BufReader::new(&to).read_line(&mut line).unwrap();
        tell.send(serde_json::from_str(&line).unwrap()).unwrap();
        (&to).write_all(answer.as_bytes()).unwrap();
    });
    told
}

/// The store of the entries, where each one says where its door is.
fn store(dir: &tempfile::TempDir, doors: &[(&str, &Path)]) -> PathBuf {
    let path = dir.path().join("flag.sqlite");
    let store = FlagStore::open(&path).unwrap();
    for (id, door) in doors {
        store.say_door(&ConversationKey::new(*id), door).unwrap();
    }
    path
}

fn goes(store: &Path, all: &[Conversation], more: Value) -> Result<Message, Not> {
    message(&config(), store, all, &phone(), &original(more), None, 2)
}

#[test]
fn it_goes_to_the_conversation_that_it_names_and_to_the_general_one_without_it() {
    let (a, b) = (Path::new("/a"), Path::new("/b"));
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir, &[("1:1", a), ("1:2", b)]);
    let goes = |all: &[Conversation], more| goes(&store, all, more);
    let all = [known("1:1"), known("1:2")];
    let says = |m: &Message, field: &str| m.says["submit"][field].clone();
    let it = goes(&all, json!({})).unwrap();
    assert_eq!((says(&it, "to"), it.doors.len()), (json!("1:1"), 1));
    assert_eq!(says(&it, "given_ago_ms"), 42);
    assert_eq!(
        says(&it, "client"),
        json!({"surface": "daimonapp", "device": "phone"})
    );
    let it = goes(&all, json!({"reply": destination(&all[1]), "visual": null})).unwrap();
    assert_eq!(says(&it, "to"), "1:2");
    assert_eq!(it.doors, [b, a]);

    // called another thing now, or asked for what is not done here
    let renewed = [
        all[0].clone(),
        Conversation {
            topic: Some("new".into()),
            ..all[1].clone()
        },
    ];
    for (all, more) in [
        (&renewed[..], json!({"reply": destination(&all[1])})),
        (&all[1..], json!({})),
        (&all[..], json!({"playback": {"x": 1}})),
        (
            &all[..],
            json!({"reply": {"source": "delivery:1", "revision": "r"}}),
        ),
    ] {
        let no = goes(all, more.clone()).unwrap_err();
        assert!(matches!(no, Not::Given(_)), "{more}: {no:?}");
    }
}

#[test]
fn what_is_not_as_the_contract_says_is_not_looked_at_further() {
    let all = [known("1:1")];
    let with = |change: &dyn Fn(&mut OriginalSubmit)| {
        let mut it = original(json!({}));
        change(&mut it);
        message(&config(), Path::new("/none"), &all, &phone(), &it, None, 0)
    };
    assert!(with(&|_| {}).is_ok());
    let wrong: [&dyn Fn(&mut OriginalSubmit); 6] = [
        &|it| it.id.0 = ID.to_uppercase(),
        &|it| it.text = " ".into(),
        &|it| it.text = "a\0".into(),
        &|it| it.text = "a".repeat(WORDS + 1),
        &|it| it.given_ago_ms = Some(u64::MAX),
        &|it| {
            it.more.insert("files".into(), json!([{"name": "x"}]));
        },
    ];
    for (i, change) in wrong.into_iter().enumerate() {
        assert!(matches!(with(change), Err(Not::Asked(_))), "{i}");
    }
    let other = with(&|it| it.binding.0 = "0".repeat(64));
    assert!(matches!(other, Err(Not::Given(_))));
    // an app that does not say when it was given: it is not said here either
    let it = with(&|it| it.given_ago_ms = None).unwrap();
    assert!(it.says["submit"].get("given_ago_ms").is_none());
}

/// Its entry, and only if nobody is there the general one. Whoever may have it
/// is the last that is asked.
#[test]
fn one_entry_takes_it_and_its_word_is_what_is_told() {
    const YES: &str = "{\"submitted\":\"0190aaaa-0000-4000-8000-000000000001\"}\n";
    let given = |own: Option<&'static str>, main: Option<&'static str>| {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        let own = own.map(|says| entry(&b, says));
        let main = main.map(|says| entry(&a, says));
        let store = store(&dir, &[("1:1", &a), ("1:2", &b)]);
        let all = [known("1:1"), known("1:2")];
        let it = goes(&store, &all, json!({"reply": destination(&all[1])})).unwrap();
        let came = give(&it);
        let has = |one: Option<mpsc::Receiver<Value>>| {
            let got = one.and_then(|o| o.try_recv().ok());
            got.map(|says| assert_eq!(says, it.says)).is_some()
        };
        (came, has(own), has(main))
    };
    assert_eq!(given(Some(YES), Some(YES)), (Ok(()), true, false));
    assert_eq!(given(None, Some(YES)), (Ok(()), false, true));
    let (came, ..) = given(None, None);
    assert!(matches!(came, Err(Not::Given(_))), "{came:?}");
    let (came, _, main) = given(Some("{\"refused\":\"it is full\"}\n"), Some(YES));
    assert_eq!((came, main), (Err(Not::Given("it is full".into())), false));
    // it ends, answers what is not an answer, or takes another
    for says in ["", "{\"unsure\":true}\n", "{\"submitted\":\"other\"}\n"] {
        let (came, _, main) = given(Some(says), Some(YES));
        assert!(matches!(came, Err(Not::Sure(_))), "{says}: {came:?}");
        assert!(!main, "{says}");
    }
}

/// Who listened and is gone left its socket: nobody is there.
#[test]
fn a_socket_that_nobody_serves_is_an_entry_that_sleeps() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("a");
    drop(UnixListener::bind(&at).unwrap());
    assert!(at.exists());
    let store = store(&dir, &[("1:1", &at)]);
    let all = [known("1:1"), known("1:2")];
    let it = goes(&store, &all, json!({})).unwrap();
    assert!(matches!(give(&it), Err(Not::Given(_))));
    // nor where one never said that it was there
    let it = message(
        &config(),
        Path::new("/none"),
        &all,
        &phone(),
        &original(json!({})),
        None,
        0,
    );
    assert!(matches!(give(&it.unwrap()), Err(Not::Given(_))));
}

#[test]
fn a_file_is_kept_whole_and_named_by_a_message_while_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("flag.sqlite");
    let bytes = "what is in it".as_bytes();
    let file = |name: &str, size: usize| {
        let of = daimon_core::files::digest(bytes);
        json!({"file_id": ID, "sha256": of.trim_start_matches("sha256:"), "name": name,
            "mime": "text/plain", "size": size})
    };
    let quoted = |v: &Value| v.to_string().replace('%', "%25").replace('"', "%22");
    let kept = keep(&store, &quoted(&file("un año 100%.txt", 13)), bytes).unwrap();
    assert_eq!(kept.name, "un año 100%.txt");
    for wrong in [
        file("../a", 13),
        file("a", 12),
        json!({"file_id": ID}),
        json!("%"),
    ] {
        let no = keep(&store, &quoted(&wrong), bytes);
        assert!(matches!(no, Err(Not::Asked(_))), "{wrong}: {no:?}");
    }
    let no = keep(&store, &quoted(&file("a", 13)), b"something else");
    assert!(matches!(no, Err(Not::Asked(_))), "{no:?}");

    let all = [known("1:1")];
    let it = original(json!({ "files": [kept] }));
    let goes = || message(&config(), &store, &all, &phone(), &it, None, 0);
    let its = goes().unwrap().says["submit"]["files"].clone();
    assert_eq!(its[0]["media_type"], "text/plain");
    std::fs::remove_dir_all(daimon_engine_flag::gateway_files(&store)).unwrap();
    let gone = goes().unwrap_err();
    assert!(
        matches!(&gone, Not::Given(why) if why.contains("100%.txt")),
        "{gone:?}"
    );
}

/// The conversations of the table that the Gateway answers too, as this door has
/// them, and the store where each one says its name and its door.
struct Typed {
    _dir: tempfile::TempDir,
    store: PathBuf,
    all: Vec<Conversation>,
    config: Config,
    rows: Vec<Value>,
}

impl Typed {
    fn new() -> Self {
        let table = include_str!("../../../daimon-engine-flag/tests/what-a-person-types.json");
        let table: Value = serde_json::from_str(table).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = store(&dir, &[]);
        let mut flag = FlagStore::open(&path).unwrap();
        let mut all = Vec::new();
        for (id, name) in table["conversations"].as_object().unwrap() {
            let id = format!("100:{id}");
            let key = ConversationKey::new(&id);
            flag.assign(&key, daimon_engine_flag::Engine::New, 1)
                .unwrap();
            flag.register_conversation(&key, name.as_str().unwrap(), 1)
                .unwrap();
            // the index has the name that it had when it was written there
            all.push(known(&id));
        }
        let mut config = config();
        config.main = Some(format!("100:{}", table["general"].as_str().unwrap()));
        Self {
            _dir: dir,
            store: path,
            all,
            config,
            rows: table["rows"].as_array().unwrap().clone(),
        }
    }

    fn asks(&self, row: &Value, device: &Device) -> Result<Message, Not> {
        let mut it = original(json!({}));
        it.binding = binding(&self.config);
        it.text = row["text"].as_str().unwrap().into();
        it.given_ago_ms = Some(row["ago"].as_u64().unwrap_or(5));
        if let Some(id) = row["chosen"].as_str() {
            let of = self.all.iter().find(|c| c.id == format!("100:{id}"));
            let of = of.map_or_else(|| destination(&known("100:99")), destination);
            it.more.insert("reply".into(), json!(of));
        }
        if row["file"] == true {
            let digest = sha256(b"abc");
            let file = json!({"file_id": ID, "sha256": digest, "name": "a", "mime": "text/plain",
                "size": 3});
            keep(&self.store, &file.to_string(), b"abc").unwrap();
            it.more.insert("files".into(), json!([file]));
        }
        message(&self.config, &self.store, &self.all, device, &it, None, 0)
    }
}

/// The one of the table, by the same words: who takes it is told which
/// conversation, and nothing else has a word of it. What is late, its entry says
/// (`tests/core_journeys/j_reception.py` runs the same table with one).
#[test]
fn what_a_person_types_goes_where_it_says_as_the_gateway_has_it() {
    let of = Typed::new();
    for row in &of.rows {
        let it = of.asks(row, &phone());
        if row["ago"].as_u64().is_some_and(|ago| ago > 30_000) && row["file"] != true {
            continue;
        }
        let Some(to) = row["to"].as_str() else {
            assert!(matches!(it, Err(Not::Given(_))), "{row}: {it:?}");
            continue;
        };
        let it = it.unwrap_or_else(|e| panic!("{row}: {e:?}"));
        assert_eq!(it.to(), format!("100:{to}"), "{row}");
        let (said, typed) = (&it.says["submit"]["text"], &it.says["submit"]["typed"]);
        let whole = typed.as_str().or(said.as_str());
        assert_eq!(whole, row["text"].as_str(), "{row}");
        // what it is goes with it: nobody reads it again
        let is = match &it.says["submit"]["is"] {
            Value::String(words) => words.clone(),
            order => {
                if let Some(op) = order["control"].as_str() {
                    op.into()
                } else {
                    let of = |name: &str| order["command"][name].as_str().unwrap().to_owned();
                    format!("{} {}", of("name"), of("args")).trim().into()
                }
            }
        };
        // The Gateway gives some of them to the general one as its text.
        let wants = row.get("door").unwrap_or(&row["as"]);
        assert_eq!(*wants, is, "{row}");
        // an order is told without the name of who it is for
        if *wants != "words" {
            let first = said.as_str().unwrap().chars().next();
            assert!(first != Some('#'), "{row}: {said}");
        }
    }
}

/// Who may not see the conversations writes only in the general one, also by
/// its words.
#[test]
fn without_the_conversations_nothing_goes_out_of_the_general_one() {
    let of = Typed::new();
    let (may, may_not) = (phone(), phone_that(false));
    for row in &of.rows {
        let (with, without) = (of.asks(row, &may), of.asks(row, &may_not));
        let there = with.as_ref().is_ok_and(|m| m.to() != "100:7");
        if there {
            assert!(matches!(without, Err(Not::Given(_))), "{row}: {without:?}");
        } else {
            assert_eq!(without, with, "{row}");
        }
    }
}

#[test]
fn what_is_of_everything_is_of_no_one_conversation() {
    let of = Typed::new();
    for text in [
        "/stop all",
        "#Bee /stop all",
        "/resume ALL",
        "/stop all status",
    ] {
        for chosen in [Value::Null, json!("8")] {
            let it = of.asks(&json!({"text": text, "chosen": chosen}), &phone());
            assert!(matches!(it, Err(Not::Given(_))), "{text}: {it:?}");
        }
    }
    // a name and no words
    for text in ["#Bee", "#Bee  "] {
        let it = of.asks(&json!({ "text": text }), &phone());
        assert!(matches!(it, Err(Not::Given(_))), "{text}: {it:?}");
    }
}

/// Without the store it is not known which conversation a name is of: nobody is
/// given it.
#[test]
fn a_name_that_cannot_be_looked_for_is_of_nobody() {
    let mut of = Typed::new();
    of.store = "/none/at/all".into();
    for text in ["#Bee hola", "#Bee /stop"] {
        let it = of.asks(&json!({ "text": text }), &phone());
        assert!(matches!(it, Err(Not::Given(_) | Not::Sure(_))), "{it:?}");
    }
}

/// Said again it is where it went, and nothing of now is looked at: not the name that
/// its words say, nor the one that they chose, nor which one is the general. Another
/// thing with its identity is not.
#[test]
fn one_that_was_given_is_there_when_it_comes_again() {
    use daimon_engine_flag::{Giving, Way, identity};
    for row in [
        json!({"text": "#Bee hola"}),
        json!({"text": "hola", "chosen": "8"}),
    ] {
        let mut of = Typed::new();
        let first = of.asks(&row, &phone()).unwrap();
        assert!(!first.again);
        let said = &first.says["submit"];
        let gave = Gave {
            person: "100",
            to: said["to"].as_str().unwrap(),
            chosen: said["chosen"].as_str(),
            text: "hola",
            typed: said["typed"].as_str(),
            recording: None,
            files: &[],
        };
        let (dedup, item) = (identity(ID), json!({"text": "hola", "author": 100}));
        let it = Giving {
            dedup: &dedup,
            gave,
            way: Way::Words,
            item: &item,
            refused: None,
        };
        let mut flag = FlagStore::open(&of.store).unwrap();
        let releases = crate::releases::installed(of.store.parent().unwrap(), &[("core-b", true)]);
        flag.give(it, &releases, 1).unwrap();
        flag.register_conversation(&ConversationKey::new("100:8"), "Moved", 2)
            .unwrap();
        let again = |of: &Typed| {
            let again = of.asks(&row, &phone()).unwrap();
            assert!(again.again && again.to() == "100:8", "{row}");
            assert_eq!(give(&again), Ok(()));
        };
        again(&of);
        let mut other = row.clone();
        other["text"] = json!(row["text"].as_str().unwrap().replace("hola", "adios"));
        let other = of.asks(&other, &phone());
        assert!(matches!(other, Err(Not::Given(_))), "{other:?}");
        let elsewhere = of.asks(&json!({"text": "hola", "chosen": "9"}), &phone());
        assert!(matches!(elsewhere, Err(Not::Given(_))), "{elsewhere:?}");
        // the journal forgot it
        let raw = rusqlite::Connection::open(&of.store).unwrap();
        raw.execute("DELETE FROM journal", []).unwrap();
        again(&of);
        // that Topic is of another conversation now
        for c in of.all.iter_mut().filter(|c| c.id == "100:8") {
            c.id = "100:88".into();
        }
        if row["chosen"].is_null() {
            again(&of);
        } else {
            let mut it = original(json!({}));
            it.binding = binding(&of.config);
            it.text = "hola".into();
            it.more
                .insert("reply".into(), json!(destination(&known("100:8"))));
            let device = phone();
            let it = message(&of.config, &of.store, &of.all, &device, &it, None, 0).unwrap();
            assert!(it.again && it.to() == "100:8");
        }
    }
}

/// An order goes as what it is, whether they chose a conversation or not. The one that
/// takes back what waits in the Gateway is not done here, and that is said.
#[test]
fn each_order_is_told_as_one_and_what_is_not_done_here_is_refused() {
    let of = Typed::new();
    for chosen in [Value::Null, json!("8"), json!("7")] {
        for (text, name, args) in [
            ("/goal go on", "/goal", "go on"),
            ("/renew", "/renew", ""),
            ("/topic Bees", "/topic", "Bees"),
            ("/new-topic Bees", "/new-topic", "Bees"),
            ("/icon x", "/icon", "x"),
            ("/resume later", "/resume", "later"),
            ("/stop it", "/stop", "it"),
            ("/Nothing of ours", "/nothing", "of ours"),
        ] {
            let it = of.asks(&json!({"text": text, "chosen": chosen}), &phone());
            let is = &it.unwrap().says["submit"]["is"];
            let want = json!({"command": {"name": name, "args": args}});
            assert_eq!(*is, want, "{text} {chosen}");
        }
        for text in ["/cancel", "#Bee /cancel", "/CANCEL all"] {
            let it = of.asks(&json!({"text": text, "chosen": chosen}), &phone());
            let Err(Not::Given(why)) = it else {
                panic!("{text} {chosen}: {it:?}")
            };
            assert!(why.contains("Nothing was withdrawn"), "{why}");
        }
    }
}

/// The entry is told which file is what they said, where one that does not know of it
/// does not look; of two it is not known which.
#[test]
fn a_recording_among_the_files_is_named_to_the_entry() {
    let dir = tempfile::tempdir().unwrap();
    let store = store(&dir, &[("1:1", Path::new("/a"))]);
    let file = |bytes: &[u8], mime: &str, spoken: bool| {
        let sha256 = stage_gateway_file(&store, bytes).unwrap();
        json!({"file_id": ID, "sha256": sha256, "name": "voice", "mime": mime, "size": bytes.len(), "spoken": spoken})
    };
    let all = [known("1:1")];
    let (note, other) = (
        file(b"one", "audio/mp4", true),
        file(b"two", "audio/mp4", true),
    );
    let (picture, text) = (
        file(b"png", "image/png", false),
        file(b"txt", "text/plain", true),
    );
    for (files, its) in [
        (json!([picture, note]), note["sha256"].clone()),
        (json!([note, other]), Value::Null),
        (json!([text]), Value::Null),
        (json!([picture]), Value::Null),
    ] {
        let says = goes(&store, &all, json!({"files": files})).unwrap().says;
        let says = &says["submit"];
        assert_eq!(says["client"]["spoken"], its, "{files}");
        assert_eq!(
            says["files"].as_array().unwrap().len(),
            files.as_array().unwrap().len()
        );
        assert!(says["files"][0]["spoken"].is_null() && says["recording"].is_null());
        let kept = said_beside(&store, &original(json!({"files": files})));
        assert_eq!(kept.is_some(), its.is_string());
    }
}
