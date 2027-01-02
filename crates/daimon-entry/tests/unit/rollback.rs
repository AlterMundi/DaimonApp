use daimon_core::ids::ConversationId;
use daimon_engine_flag::PauseAsk;
use serde_json::json;

use super::*;

/// Every setting an earlier release refuses is a blocker, the body's base
/// context among them, so a downgrade is never reported "ok" while the
/// earlier entry would refuse the configuration.
#[test]
fn the_base_context_settings_block_a_downgrade() {
    let raw = json!({
        "dir": "/x", "human": "1", "max_file_bytes": 1,
        "body_orientation": "/o", "doctrine": "/d", "dmk_writer": "/w",
        "display_name": "n", "embodiment_label": {"being": "b", "host": "h"},
        "labels_registry": "/l",
        "human_identity": "/h", "direction": {}, "adapters": {}, "opened_by_itself": true,
        "core": {"automatic_limit": 9, "wait_background_grace_ms": 1, "failure_trials_ms": [1]}
    });
    let blockers = refused_settings(&raw);
    for key in [
        "max_file_bytes",
        "adapters",
        "body_orientation",
        "doctrine",
        "dmk_writer",
        "display_name",
        "embodiment_label",
        "labels_registry",
        "human_identity",
        "direction",
        "opened_by_itself",
        "core.wait_background_grace_ms",
        "core.failure_trials_ms",
    ] {
        assert!(
            blockers.contains(&format!("remove `{key}` from the configuration")),
            "{key}: {blockers:?}"
        );
    }
    assert!(!blockers.iter().any(|b| b.contains("automatic_limit")));
    assert!(refused_settings(&json!({"dir": "/x", "human": "1"})).is_empty());
}

/// A being that is only in the app cannot go back to a release from before
/// that, and says so in one sentence: there is nothing to remove.
#[test]
fn a_being_only_in_the_app_has_no_earlier_release() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("entry.json");
    let back = |home: &Value, reads| {
        let mut config = json!({
            "dir": dir.path(), "adapter": {"program": "a", "profile": "p"},
            "conversation": {"id": "1:8", "name": "n", "harness": "h"},
            "flag_store": dir.path().join("flag"), "status": "127.0.0.1:0", "ready_file": "/r",
            "human": "1", "being": "b", "embodiment": "e", "app_stream": {"store": "/s"}
        });
        config
            .as_object_mut()
            .unwrap()
            .extend(home.as_object().unwrap().clone());
        std::fs::write(&path, config.to_string()).unwrap();
        check(&path, reads, true)
    };
    let no = "this being is only in DaimonApp (`app_home`), which no earlier release serves";
    for home in [
        json!({"app_home": "1:1"}),
        json!({"app_home": "1:1", "telegram": null}),
    ] {
        for reads in PROJECTS..APP_HOME {
            assert_eq!(back(&home, reads).unwrap().blockers, [no], "{reads}");
        }
        assert_eq!(back(&home, APP_HOME), Ok(Found::default()));
    }
    // One with Telegram goes back to any of them, as before.
    for reads in PROJECTS..=APP_HOME {
        assert_eq!(
            back(&json!({"telegram": "http://x"}), reads),
            Ok(Found::default())
        );
    }
    let with = refused_settings(&json!({"dir": "/x", "human": "1", "telegram": "http://x"}));
    assert!(with.is_empty(), "{with:?}");
    // Not set, and still a key that an earlier release refuses.
    let null = refused_settings(&json!({"telegram": "http://x", "app_home": null}));
    assert_eq!(null, ["remove `app_home` from the configuration"]);
}

/// Whatever a file of the Topic names of its release has to be there.
#[test]
fn what_a_release_lacks_is_named() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("bin")).unwrap();
    std::fs::write(dir.path().join("bin/a"), "").unwrap();
    let text = r#"{"program": "{release}/bin/a", "args": ["--x={release}/bin/b", "P={release}/bin/a:{release}/c d"], "dir": "{release}"}"#;
    assert_eq!(missing(text, dir.path()).unwrap(), ["bin/b", "c"]);
    // One that cannot be looked for is not one that is missing.
    let long = format!("{{release}}/{}", "x".repeat(300));
    assert!(missing(&long, dir.path()).is_err());
}

/// Only what was read and is not of this release is a no.
#[test]
fn only_what_was_looked_at_is_incompatible() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("entry.json");
    let config = |more: &str| {
        let body = format!(
            r#"{{"dir": {:?}, "human": "1", "conversation": {{"id": "1:2", "name": "T", "harness": "x"}},
                "flag_store": "/f", "telegram": "http://127.0.0.1:9", "status": "127.0.0.1:0", "ready_file": "/r",
                "being": "b", "embodiment": "e",
                "adapter": {{"program": "/none", "profile": "p"}}{more}}}"#,
            dir.path()
        );
        std::fs::write(&at, &body).unwrap();
        takes_over(&at).unwrap_err()
    };
    let proved = |e: &Unfit| matches!(e, Unfit::Proved(_));

    let later = config(r#", "of_a_later_release": 1"#);
    assert!(
        proved(&later) && later.why().contains("of_a_later_release"),
        "{later:?}"
    );
    std::fs::write(dir.path().join("settings.json"), r#""a later form""#).unwrap();
    let chosen = config("");
    assert!(proved(&chosen), "{chosen:?}");
    std::fs::write(dir.path().join("settings.json"), r#"{"cut"#).unwrap();
    let cut = config("");
    assert!(
        matches!(&cut, Unfit::Unseen(w) if w.contains("settings")),
        "{cut:?}"
    );
    std::fs::remove_file(dir.path().join("settings.json")).unwrap();
    // The same configuration, cut wherever it may be, also after a key that this
    // release does not know, says nothing. Whole again, it does.
    config(r#", "of_a_later_release": 1"#);
    let whole = std::fs::read(&at).unwrap();
    for end in 0..whole.len() {
        std::fs::write(&at, &whole[..end]).unwrap();
        let cut = takes_over(&at).unwrap_err();
        assert!(!proved(&cut), "cut at {end}: {cut:?}");
    }
    std::fs::write(&at, &whole).unwrap();
    assert!(proved(&takes_over(&at).unwrap_err()));
    std::fs::remove_file(&at).unwrap();
    assert!(matches!(takes_over(&at), Err(Unfit::Unseen(_))));

    assert_eq!(
        answer(&Ok(())),
        json!({"ok": true, "state": STATE, "error": null})
    );
    let unseen = answer(&Err(cut));
    assert_eq!(
        (&unseen["ok"], &unseen["incompatible"]),
        (&json!(false), &json!(false))
    );
    let said = answer(&Err(later));
    assert_eq!(
        (&said["ok"], &said["incompatible"]),
        (&json!(false), &json!(true))
    );
}

/// A list of servers that is cut names a file that is of nobody.
#[test]
fn a_document_that_is_cut_proves_nothing() {
    let whole = br#"{"mcpServers": {"a": {"command": "{release}/bin/daimon-entry"}}}"#;
    let read = |body: &[u8]| document::<serde::de::IgnoredAny>("list", body).map(drop);
    assert_eq!(read(whole), Ok(()));
    for end in 0..whole.len() {
        assert!(matches!(read(&whole[..end]), Err(Unfit::Unseen(_))));
    }
    let later = document::<crate::settings::Chosen>("chosen", br#""later""#);
    assert!(matches!(later, Err(Unfit::Proved(_))));
}

/// A store that another process holds, that is cut, or whose documents did not
/// decode, which does not say whether they are whole, proves nothing.
#[test]
fn a_store_that_is_busy_is_not_known() {
    let dir = tempfile::tempdir().unwrap();
    let live = dir.path().join("core.sqlite");
    drop(Store::open(&live).unwrap());
    let look = |live: &Path| -> Result<(), Unfit> {
        snapshot(live, CORE, false, |copy| {
            Core::open(
                Store::open(copy)?,
                daimon_core::CoreConfig::default(),
                Timestamp(1),
            )?;
            Ok(())
        })
    };
    assert_eq!(look(&live), Ok(()));
    let other = Connection::open(&live).unwrap();
    other
        .execute_batch(
            "PRAGMA locking_mode=EXCLUSIVE; PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE;",
        )
        .unwrap();
    let busy = look(&live);
    assert!(
        matches!(&busy, Err(Unfit::Unseen(w)) if w.contains("locked")),
        "{busy:?}"
    );
    other.execute_batch("ROLLBACK").unwrap();
    drop(other);
    assert_eq!(look(&live), Ok(()), "once it is free it answers");

    let writes = Connection::open(&live).unwrap();
    writes
        .execute(
            "INSERT INTO docs(kind, id, body) VALUES('turn', 't', '{\"of\": \"later\"}')",
            [],
        )
        .unwrap();
    drop(writes);
    assert!(
        matches!(look(&live), Err(Unfit::Unseen(_))),
        "{:?}",
        look(&live)
    );
    std::fs::write(
        &live,
        b"not a store at all, and longer than a header of one",
    )
    .unwrap();
    assert!(matches!(look(&live), Err(Unfit::Unseen(_))));
}

/// The four settings of projects have one place, `projects.json`. There, a file
/// that is no such one is an error with its reason, and no file is no project;
/// in `entry.json` each is refused by its name.
#[test]
fn the_settings_of_projects_have_one_place() {
    use crate::project::Settings;
    let dir = tempfile::tempdir().unwrap();
    let entry = dir.path().join("entry.json");
    let of = |text: &str| {
        std::fs::write(dir.path().join("projects.json"), text).unwrap();
        Settings::beside(&entry)
    };
    assert!(Settings::beside(&entry).unwrap().project.is_none());
    let read = of(r#"{"projects_registry": "/p", "project": "a", "project_rest_ms": 1}"#).unwrap();
    assert_eq!(read.project.as_deref(), Some("a"));
    for wrong in [
        "",
        "{",
        "[]",
        "null",
        r#"{"projekt": "a"}"#,
        r#"{"project": "a"}"#,
    ] {
        let why = of(wrong).unwrap_err();
        assert!(why.contains("projects.json: "), "{wrong}: {why}");
    }
    std::fs::remove_file(dir.path().join("projects.json")).unwrap();
    std::os::unix::fs::symlink("/nowhere", dir.path().join("projects.json")).unwrap();
    assert!(
        Settings::beside(&entry).is_err(),
        "it is there, and not read"
    );
    for key in [
        "projects_registry",
        "project",
        "project_conversations",
        "project_rest_ms",
    ] {
        std::fs::write(&entry, json!({ key: null }).to_string()).unwrap();
        let why = Config::read(&entry).unwrap_err();
        assert!(why.contains(key) && why.contains("projects.json"), "{why}");
    }
}

/// A release that says 2 or more reads the pause, and one that says as much as
/// this is asked nothing.
#[test]
fn a_release_that_reads_the_pause_is_not_kept_by_it() {
    let nothing = Path::new("/nonexistent/entry.json");
    assert_eq!(paused(nothing, PAUSES), Ok(None));
    assert!(paused(nothing, 1).is_err());
    assert_eq!(check(nothing, STATE, false), Ok(Found::default()));
    assert!(check(nothing, PROJECTS, false).is_err());
}

/// The bindings of DMK v4 keep a Topic only from what does not read them: a
/// later number for something else takes no way back from it.
#[test]
fn a_release_that_reads_dmk_v4_is_not_kept_by_its_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str, body: Value| {
        let path = dir.path().join(name);
        std::fs::write(&path, body.to_string()).unwrap();
        path
    };
    let v4 = at(
        "v4",
        json!({"schema": RECALL_V4, "being_ref": "b", "body_ref": "x", "pools": [{"name": "main"}]}),
    );
    let list = at(
        "list",
        json!({"servers": [{"name": "m", "custody": {"kind": "dmk_recall", "binding": v4,
            "being_ref": "b", "body_ref": "x"}}]}),
    );
    let entry = at(
        "entry.json",
        json!({
            "dir": dir.path(), "adapter": {"program": "a", "profile": "p", "mcp_servers": list},
            "conversation": {"id": "1:8", "name": "n", "harness": "h"},
            "flag_store": dir.path().join("flag"), "status": "127.0.0.1:0", "ready_file": "/r",
            "human": "1", "being": "b", "embodiment": "e", "telegram": "http://x"
        }),
    );
    let blockers = |reads| check(&entry, reads, true).unwrap().blockers;
    assert!(matches!(&blockers(PROJECTS)[..], [one] if one.contains("DMK v4")));
    for reads in MEMORIES..=STATE {
        assert!(blockers(reads).is_empty(), "{reads}");
    }
}

/// An earlier release reads only v3's binding: with v4's its sessions would
/// have no memory, and nothing would say so.
#[test]
fn a_binding_of_dmk_v4_is_found_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, body: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, body).unwrap();
        path
    };
    let binding = |schema: &str| {
        json!({ "schema": schema, "being_ref": "b", "body_ref": "x", "pools": [{ "name": "main" }] })
            .to_string()
    };
    let v3 = file("v3", &binding(RECALL_V3));
    let v4 = file("v4", &binding(RECALL_V4));
    let gone = dir.path().join("gone");
    let server = |binding: &Path| json!({ "name": "m", "custody": { "kind": "dmk_recall", "binding": binding, "being_ref": "b", "body_ref": "x" } });
    let list = |servers: Value| file("list", &json!({ "servers": servers }).to_string());
    let all = list(json!([
        server(&v3),
        server(&v4),
        server(&gone),
        { "name": "file", "custody": { "kind": "private_file", "path": v4 } },
        { "name": "plain", "custody": null },
        { "name": "plainer" }
    ]));
    // One that is not there blocks nothing.
    assert_eq!(only_v4(&all), Ok(vec![v4.clone()]));

    // What is there and is not known is never a pass. The reason names the
    // file, and nothing of what it holds.
    let refused = |list: &Path, at: &Path| {
        let why = only_v4(list).unwrap_err();
        assert!(why.starts_with(&format!("{}: ", at.display())), "{why}");
        assert!(!why.contains("secret-word"), "{why}");
    };
    refused(&gone, &gone);
    for body in [
        "",
        "{}",
        "[]",
        r#"{"servers": {"secret-word": 1}}"#,
        r#"{"servers": ["secret-word"]}"#,
        r#"{"servers": [{"name": "m", "custody": "secret-word"}]}"#,
        r#"{"servers": [{"name": "m", "custody": {}}]}"#,
        r#"{"servers": [{"name": "m", "custody": {"kind": "dmk_recall"}}]}"#,
        r#"{"servers": [{"name": "m", "custody": {"kind": "secret-word", "binding": "/x"}}]}"#,
        r#"{"servers": [{"name": "m", "custody": {"kind": "dmk_recall", "binding": "secret-word", "being_ref": "b", "body_ref": "x"}}]}"#,
        r#"{"servers": [{"name": "m", "custody": {"kind": "dmk_recall", "binding": "{release}/x", "being_ref": "b", "body_ref": "x"}}]}"#,
    ] {
        // The last: this program is of no release.
        let list = file("wrong", body);
        refused(&list, &list);
    }
    let nowhere = dir.path().join("nowhere");
    std::os::unix::fs::symlink(&gone, &nowhere).unwrap();
    refused(&list(json!([server(&nowhere)])), &nowhere);
    refused(&list(json!([server(dir.path())])), dir.path());
    for body in [
        "",
        "{",
        "{}",
        "[]",
        r#""secret-word""#,
        &binding("before.deep-recall.binding/v1"),
        &binding(RECALL_V3).replace("\"b\"", "\"secret-word\""),
        &binding(RECALL_V4).replace("\"x\"", "\"secret-word\""),
        &binding(RECALL_V4).replace(r#"{"name":"main"}"#, ""),
        &binding(RECALL_V4).replace(r#"{"name":"main"}"#, r#""secret-word""#),
    ] {
        let wrong = file("wrong", body);
        refused(&list(json!([server(&v3), server(&wrong)])), &wrong);
    }

    // One that serves projects is asked this.
    list(json!([server(&v4)]));
    let entry = file(
        "entry.json",
        &json!({
            "dir": dir.path().join("entry"),
            "adapter": {"program": "a", "profile": "p", "mcp_servers": dir.path().join("list")},
            "conversation": {"id": "100:8", "name": "n", "harness": "h"},
            "flag_store": dir.path().join("flag"), "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
            "ready_file": dir.path().join("r"), "human": "100", "being": "b", "embodiment": "e"
        })
        .to_string(),
    );
    let found = check(&entry, PROJECTS, false).unwrap();
    let [why] = &found.blockers[..] else {
        panic!("{found:?}");
    };
    assert!(why.contains("step3 --back") && why.contains(&v4.display().to_string()));
    assert!(!why.contains(GOES_BACK_BY_ITSELF) && found.until.is_none());
    std::fs::write(&v4, binding(RECALL_V3)).unwrap();
    assert_eq!(check(&entry, PROJECTS, false), Ok(Found::default()));
}

/// The order came while nobody served the Topic: the core never saw it.
#[test]
fn an_order_the_core_never_saw_holds_the_earlier_release_too() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("flag.sqlite");
    let path = dir.path().join("entry.json");
    let config = json!({
        "dir": dir.path().join("entry"), "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "n", "harness": "h"},
        "flag_store": store, "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": dir.path().join("r"), "human": "100", "being": "b", "embodiment": "e"
    });
    std::fs::write(&path, config.to_string()).unwrap();
    let now = Timestamp::now().0;
    let mut flag = FlagStore::open(&store).unwrap();
    assert_eq!(paused(&path, 1), Ok(None));
    let stand = PauseAsk::Stand("100".into(), now + 600_000);
    flag.decide_pause((now, 1), &stand, now).unwrap();
    // The person took this conversation out of the one before, not of this.
    let conv = ConversationId::new("100:8");
    let until = Ok(Some(Timestamp(now + 600_000)));
    for (resumed, held) in [(0, until.clone()), (2, Ok(None))] {
        let mut config: Config = serde_json::from_value(config.clone()).unwrap();
        config.dir = dir.path().join("entry");
        std::fs::create_dir_all(&config.dir).unwrap();
        let store = Store::open(&config.dir.join("core.sqlite")).unwrap();
        let mut core = Core::open(store, crate::core_config(&config), Timestamp(now)).unwrap();
        crate::prepare(&mut core, &config, None).unwrap();
        let asked = Order::telegram(Timestamp(now), resumed);
        let by = crate::human(&config);
        core.resume_or_tell(Timestamp(now), &conv, by, Some(asked))
            .unwrap();
        drop(core);
        assert_eq!(paused(&path, 1), held);
    }
    flag.decide_pause((now, 3), &stand, now + 1).unwrap();
    assert_eq!(paused(&path, 1), until);
    // The reason and its end are of one reading.
    let found = check(&path, 1, true).unwrap();
    assert_eq!(Ok(found.until), until);
    let [why] = &found.blockers[..] else {
        panic!("{found:?}");
    };
    // What the start-topic of an earlier release makes of it, and what else
    // it may say, which stays a reason.
    let said = |left: &str| format!("core-new left what core-old cannot take: {left}");
    assert!(only_paused(&said(why)));
    assert!(!only_paused(&said(&format!("{why}; remove `x`"))));
    assert!(!only_paused(&said("a file still waits")));
    assert!(!only_paused("it did not stay open in 3 tries"));
    flag.decide_pause((now, 4), &PauseAsk::End, now + 1)
        .unwrap();
    assert_eq!(paused(&path, 1), Ok(None));
}

/// What a microphone heard waits in the core and in the journal: who only looks
/// changes nothing, the earlier entry finds none of it, and this one has it all.
#[test]
fn what_was_heard_is_set_aside_in_the_core_and_in_the_journal() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("flag.sqlite");
    let path = dir.path().join("entry.json");
    let config = json!({
        "dir": dir.path().join("entry"), "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "n", "harness": "h"},
        "flag_store": store, "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": dir.path().join("r"), "human": "100", "being": "b", "embodiment": "e"
    });
    std::fs::write(&path, config.to_string()).unwrap();
    let config: Config = serde_json::from_value(config).unwrap();
    std::fs::create_dir_all(&config.dir).unwrap();
    let (key, now) = (ConversationKey::new("100:8"), Timestamp::now());
    let mut flag = FlagStore::open(&store).unwrap();
    flag.assign(&key, Engine::New, now.0).unwrap();
    flag.put_back(&key, STATE).unwrap();
    let hear = |flag: &mut FlagStore, id: &str| {
        let payload = json!({"module": "heard", "kind": "heard", "dedup": id, "text": "Hello?",
            "heard": {"place": "kitchen", "microphone": "table", "at": 1}});
        flag.journal_heard(Some(key.clone()), payload, now.0)
    };
    hear(&mut flag, "mic:1").unwrap();
    let open = || {
        let store = Store::open(&config.dir.join("core.sqlite")).unwrap();
        Core::open(store, crate::core_config(&config), now).unwrap()
    };
    let waiting = |core: &Core| {
        let heard = |o: &&daimon_core::observe::OriginalView| o.heard.is_some();
        core.observe().originals.iter().filter(heard).count()
    };
    let mut core = open();
    crate::prepare(&mut core, &config, None).unwrap();
    let envelope = json!({"chat_type": null, "raw": null,
        "heard": {"place": "kitchen", "microphone": "table", "at": 1}});
    core.receive(
        now,
        daimon_core::engine::Incoming {
            conversation: ConversationId::new("100:8"),
            author: daimon_core::model::Author::Module {
                name: "heard".into(),
            },
            surface: daimon_core::model::Surface::Internal,
            kind: daimon_core::model::InputKind::VoiceTranscript,
            text: "And now?".into(),
            attachments: Vec::new(),
            return_address: daimon_core::model::ReturnAddress {
                surface: daimon_core::model::Surface::Telegram,
                conversation: "100:8".into(),
                message: None,
            },
            audience: daimon_core::model::Audience::Everyone,
            wake: daimon_core::model::WakeClass::Routine,
            dedup: Some("journal:9".into()),
            envelope: Some(serde_json::from_value(envelope).unwrap()),
        },
    )
    .unwrap();
    drop(core);
    let waits = |flag: &FlagStore| flag.waiting_conversation(Engine::New, &key).unwrap().len();
    assert_eq!(check(&path, APP_HOME, true), Ok(Found::default()));
    assert_eq!(
        (waiting(&open()), waits(&flag)),
        (1, 1),
        "it was only asked"
    );
    // Nobody leaves it with an entry that runs.
    let runs = crate::writer_lock(&store, &key, Duration::ZERO).unwrap();
    assert!(check(&path, APP_HOME, false).is_err());
    drop(runs);
    for _ in 0..2 {
        assert_eq!(check(&path, APP_HOME, false), Ok(Found::default()));
        assert_eq!((waiting(&open()), waits(&flag)), (0, 0));
    }
    assert!(hear(&mut flag, "mic:2").is_err(), "it would take it");
    let mut core = open();
    crate::prepare(&mut core, &config, None).unwrap();
    flag.put_back(&key, STATE).unwrap();
    assert_eq!((waiting(&core), waits(&flag)), (1, 1));
    hear(&mut flag, "mic:2").unwrap();
    drop(core);
    // The release that knows what was heard keeps it, and not what a module tells.
    flag.journal_notice(&key, "disk", "It is full", now.0)
        .unwrap();
    assert_eq!(waits(&flag), 3);
    assert_eq!(check(&path, HEARD, true), Ok(Found::default()));
    assert_eq!(waits(&flag), 3, "it was only asked");
    assert_eq!(check(&path, HEARD, false), Ok(Found::default()));
    assert_eq!((waiting(&open()), waits(&flag)), (1, 2));
}

/// What the person wrote by a door of their apps is kept from an earlier entry,
/// and whoever asks is told how many: before, and once it was set aside.
#[test]
fn what_the_person_wrote_by_a_door_is_kept_and_told() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("flag.sqlite");
    let path = dir.path().join("entry.json");
    let config = json!({
        "dir": dir.path().join("entry"), "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "n", "harness": "h"},
        "flag_store": store, "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": dir.path().join("r"), "human": "100", "being": "b", "embodiment": "e"
    });
    std::fs::write(&path, config.to_string()).unwrap();
    assert_eq!(kept(&path, HEARD), Ok(None));
    let (key, mut flag) = (
        ConversationKey::new("100:8"),
        FlagStore::open(&store).unwrap(),
    );
    flag.assign(&key, Engine::New, 1).unwrap();
    flag.put_back(&key, STATE).unwrap();
    assert_eq!(kept(&path, HEARD), Ok(None));
    let item = json!({"text": "Hello", "author": 100, "door": {"unit": "u"}});
    let gave = daimon_engine_flag::Gave {
        person: "100",
        to: key.as_str(),
        chosen: None,
        text: "Hello",
        typed: None,
        recording: None,
        files: &[],
    };
    let it = daimon_engine_flag::Giving {
        dedup: "door:1",
        gave,
        way: daimon_engine_flag::Way::Words,
        item: &item,
        refused: None,
    };
    flag.give(it, 2).unwrap();
    let told = |n: u32| {
        kept(&path, n)
            .unwrap()
            .is_some_and(|t| t.starts_with("1 of"))
    };
    for only_looks in [true, false, false] {
        assert!(told(HEARD) && told(0) && !told(STATE));
        assert_eq!(check(&path, HEARD, only_looks), Ok(Found::default()));
        let waits = flag.waiting_conversation(Engine::New, &key).unwrap().len();
        assert_eq!(waits, usize::from(only_looks));
    }
    assert!(told(HEARD));
}
