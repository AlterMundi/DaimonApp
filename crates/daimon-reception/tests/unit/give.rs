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
    Device {
        id: "g".repeat(64),
        person: "p".into(),
        kind: "phone".into(),
        may: crate::May::default(),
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

/// What begins with the name of a conversation is for it, and no other is told.
#[test]
fn words_that_choose_a_conversation_go_there_and_only_there() {
    let dir = tempfile::tempdir().unwrap();
    let doors = ["/a", "/b", "/c"].map(Path::new);
    let path = store(
        &dir,
        &[("1:1", doors[0]), ("1:2", doors[1]), ("1:3", doors[2])],
    );
    let all = [
        known("1:1"),
        known("1:2"),
        known("1:3"),
        known("1:4"),
        known("1:5"),
    ];
    let all = all.map(|c| Conversation {
        name: match c.id.as_str() {
            "1:2" => "Garden",
            "1:4" | "1:5" => "Same",
            _ => "Other name",
        }
        .into(),
        ..c
    });
    let mut flag = FlagStore::open(&path).unwrap();
    for (id, name) in [("1:1", "Home"), ("1:3", "Ratios")] {
        let key = ConversationKey::new(id);
        flag.assign(&key, daimon_engine_flag::Engine::New, 1)
            .unwrap();
        flag.register_conversation(&key, name, 1).unwrap();
    }
    let goes = |text: &str, more| {
        let mut it = original(more);
        it.text = text.into();
        message(&config(), &path, &all, &phone(), &it, None, 2).map(|m| {
            let said = m.says["submit"].clone();
            let text = |name: &str| said[name].as_str().unwrap_or_default().to_owned();
            (text("to"), text("text"), text("typed"))
        })
    };
    let to = |to: &str, text: &str, typed: &str| Ok((to.into(), text.into(), typed.into()));
    for (text, came) in [
        ("#Ratios hola", to("1:3", "hola", "#Ratios hola")),
        ("/self#ratios hola", to("1:3", "hola", "/self#ratios hola")),
        ("#garden /stop", to("1:2", "/stop", "#garden /stop")),
        ("#t2 hola", to("1:2", "hola", "#t2 hola")),
        // the general one itself, and what is no conversation: words like others
        ("#Home hola", to("1:1", "#Home hola", "")),
        ("#nobody hola", to("1:1", "#nobody hola", "")),
        ("hola #Ratios", to("1:1", "hola #Ratios", "")),
    ] {
        assert_eq!(goes(text, json!({})), came, "{text}");
    }
    for text in ["#Same hola", "#Ratios", "#Ratios  "] {
        let no = goes(text, json!({}));
        assert!(matches!(no, Err(Not::Given(_))), "{text}: {no:?}");
    }
    // one that they chose in the list gets all that they wrote
    let named = json!({"reply": destination(&all[1])});
    assert_eq!(goes("#Ratios hola", named), to("1:2", "#Ratios hola", ""));
    // without the store it is not known which one it is: nobody is given it
    let none = Path::new("/none/at/all");
    let mut it = original(json!({}));
    it.text = "#Ratios hola".into();
    let no = message(&config(), none, &all, &phone(), &it, None, 0);
    assert!(matches!(no, Err(Not::Given(_))), "{no:?}");
}
