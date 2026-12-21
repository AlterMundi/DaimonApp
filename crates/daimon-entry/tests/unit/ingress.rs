use super::*;
use serde_json::json;

fn config() -> Config {
    serde_json::from_value(json!({
        "dir": "/tmp/x", "adapter": {"program": "a", "profile": "p"},
        "conversation": {"id": "100:8", "name": "Rewrite", "harness": "h"},
        "flag_store": "/tmp/f", "telegram": "http://127.0.0.1:1/bot", "status": "127.0.0.1:0",
        "ready_file": "/tmp/r", "human": "100", "being": "b", "embodiment": "e"
    }))
    .unwrap_or_else(|e| panic!("{e}"))
}

fn entry(entry: EntryPoint, kind: IngressKind, payload: Value) -> JournalEntry {
    JournalEntry {
        seq: 1,
        conversation: ConversationKey::new("100:8"),
        entry,
        kind,
        dedup: "d".into(),
        payload,
        at: 0,
    }
}

/// An update as the old engine journals it: with `x_control` for a
/// command, the way its `normalize_command` reads one.
fn update(text: &str) -> Value {
    let mut u = raw_update(text);
    if let Some(rest) = text.trim().strip_prefix('/') {
        let (name, args) = rest.split_once(' ').unwrap_or((rest, ""));
        let name = name.split('@').next().unwrap_or_default().to_lowercase();
        u["x_control"] = json!({"command": format!("/{name}"), "args": args.trim()});
    }
    u
}

/// An update journaled without the old engine's recognition.
fn raw_update(text: &str) -> Value {
    json!({"update_id": 7, "message": {"message_id": 41, "chat": {"id": 100}, "message_thread_id": 8,
           "from": {"id": 100}, "text": text}})
}

#[test]
fn a_telegram_message_is_a_human_original_answered_in_place() {
    let Item::Original(o) = item(
        &config(),
        &entry(EntryPoint::Telegram, IngressKind::Human, update("hola")),
    ) else {
        panic!("not an original")
    };
    assert_eq!(o.text, "hola");
    assert_eq!(o.dedup.as_deref(), Some("tg:7"));
    assert!(o.author.is_human());
    assert_eq!(o.return_address.surface, Surface::Telegram);
    assert_eq!(o.return_address.message.as_deref(), Some("41"));
}

#[test]
fn stops_from_a_command_or_a_typed_stop_order_are_controls() {
    let c = config();
    assert_eq!(
        item(
            &c,
            &entry(
                EntryPoint::Telegram,
                IngressKind::Control,
                recognized_update("pará todo", json!({"stop_phrase": true}))
            )
        ),
        Item::Control("stop".into())
    );
    assert_eq!(
        item(
            &c,
            &entry(EntryPoint::Telegram, IngressKind::Human, update("/stop"))
        ),
        Item::Control("stop".into())
    );
    assert_eq!(
        item(
            &c,
            &entry(
                EntryPoint::Telegram,
                IngressKind::Human,
                update("/resume@bot")
            )
        ),
        Item::Control("resume".into())
    );
    assert_eq!(
        item(
            &c,
            &entry(EntryPoint::Web, IngressKind::Control, json!({"op": "stop"}))
        ),
        Item::Control("stop".into())
    );
}

#[test]
fn another_thread_is_refused() {
    let mut u = update("x");
    u["message"]["message_thread_id"] = json!(9);
    assert!(matches!(
        item(
            &config(),
            &entry(EntryPoint::Telegram, IngressKind::Human, u)
        ),
        Item::Refused(_)
    ));
}

#[test]
fn a_session_request_is_refused_while_coordination_is_off() {
    let p = json!({"instruction": "i1", "dedup": "instruction:i1", "text": "q", "from": "100:7", "obligation": "r1"});
    let asked = entry(EntryPoint::SessionRequest, IngressKind::Return, p);
    assert!(matches!(item(&config(), &asked), Item::Refused(_)));
}

fn recognized_update(text: &str, control: Value) -> Value {
    let mut u = update(text);
    u["x_control"] = control;
    u
}

#[test]
fn the_old_engines_recognition_is_applied_as_it_is() {
    let c = config();
    let cases = [
        (
            "/stop",
            json!({"command": "/stop", "args": ""}),
            Some("stop"),
        ),
        (
            "/STOP",
            json!({"command": "/stop", "args": ""}),
            Some("stop"),
        ),
        (
            " /stop ",
            json!({"command": "/stop", "args": ""}),
            Some("stop"),
        ),
        (
            "/stop status",
            json!({"command": "/stop", "args": "status"}),
            None,
        ),
        (
            "/stop release",
            json!({"command": "/stop", "args": "release"}),
            None,
        ),
        (" /status", json!({"command": "/status", "args": ""}), None),
        (
            "/resume",
            json!({"command": "/resume", "args": ""}),
            Some("resume"),
        ),
        ("pará todo", json!({"stop_phrase": true}), Some("stop")),
    ];
    for (text, control, want) in cases {
        let got = item(
            &c,
            &entry(
                EntryPoint::Telegram,
                IngressKind::Control,
                recognized_update(text, control),
            ),
        );
        match want {
            Some(op) => assert_eq!(got, Item::Control(op.into()), "{text}"),
            None => assert!(matches!(&got, Item::Unavailable(_)), "{text}: {got:?}"),
        }
    }
    // Without the old engine's recognition, a command-looking text or
    // caption is an ordinary message: no state change.
    for text in ["/resume", "/stop", "/STOP", "/status"] {
        assert!(
            matches!(
                item(
                    &c,
                    &entry(EntryPoint::Telegram, IngressKind::Human, raw_update(text))
                ),
                Item::Original(_)
            ),
            "{text}"
        );
    }
    let mut photo = raw_update("");
    photo["message"]["caption"] = json!("/resume");
    photo["message"]["photo"] = json!([{"file_id": "p"}]);
    assert!(matches!(
        item(&c, &entry(EntryPoint::Telegram, IngressKind::Human, photo)),
        Item::Media(..)
    ));
    // A control the old engine did not name changes nothing.
    assert!(matches!(
        item(
            &c,
            &entry(EntryPoint::Telegram, IngressKind::Control, update("hola"))
        ),
        Item::Unavailable(_)
    ));
}

#[test]
fn unknown_commands_are_answered_and_never_stop() {
    let c = config();
    for text in ["/status", "/pause@bot", "/goal ship it"] {
        for kind in [IngressKind::Human, IngressKind::Control] {
            let got = item(&c, &entry(EntryPoint::Telegram, kind, update(text)));
            assert!(
                matches!(&got, Item::Unavailable(t) if t.contains("not available")),
                "{text}: {got:?}"
            );
        }
    }
    assert!(matches!(
        item(
            &c,
            &entry(
                EntryPoint::Web,
                IngressKind::Control,
                json!({"op": "pause_goal"})
            )
        ),
        Item::Unavailable(_)
    ));
}

#[test]
fn a_session_request_is_attributed_to_the_asking_conversation() {
    let p = json!({"instruction": "i1", "dedup": "instruction:i1", "text": "q", "from": "100:7", "from_name": "Integradora", "obligation": "r1"});
    let mut c = config();
    c.cross_engine = true;
    let Item::Request(request) = item(
        &c,
        &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
    ) else {
        panic!("not a request")
    };
    assert_eq!(
        author(&request),
        Author::Session {
            id: "100:7".into(),
            name: Some("Integradora".into()),
            request: "r1".into(),
            parent: None,
            depth: 0,
            arbiter: false,
        }
    );
}

#[test]
fn a_routed_human_message_is_never_answered_on_another_surface() {
    let p = json!({"instruction": "i2", "dedup": "instruction:i2", "text": "texto literal"});
    assert!(matches!(
        item(
            &config(),
            &entry(EntryPoint::SessionRequest, IngressKind::Return, p)
        ),
        Item::Refused(_)
    ));
}

#[test]
fn a_web_submission_is_answered_in_the_app_through_the_gateway() {
    // The general's own submission (no return given): its own key.
    let p = json!({"text": "hola", "client_id": "in-1", "author": 100,
                   "audience": null, "submit": "{}", "private_host_access": false});
    let Item::Original(o) = item(&config(), &entry(EntryPoint::Web, IngressKind::Human, p)) else {
        panic!("not an original")
    };
    assert_eq!(o.dedup.as_deref(), Some("web:in-1"));
    assert!(o.author.is_human());
    assert_eq!(o.surface, Surface::Web);
    assert_eq!(
        o.return_address,
        ReturnAddress {
            surface: Surface::Web,
            conversation: "100:8".into(),
            message: Some("in-1".into())
        }
    );
    // A voice transcript, with the app conversation it came from.
    let p = json!({"text": "dicho", "client_id": "in-2", "voice": true,
                   "return": {"surface": "web", "conversation": "100:1", "message": "in-2"}});
    let Item::Original(o) = item(&config(), &entry(EntryPoint::Web, IngressKind::Human, p)) else {
        panic!("not an original")
    };
    assert_eq!(o.kind, InputKind::VoiceTranscript);
    assert_eq!(o.return_address.conversation, "100:1");
    // Without its client id there is nothing to answer.
    let p = json!({"text": "x"});
    assert!(matches!(
        item(&config(), &entry(EntryPoint::Web, IngressKind::Human, p)),
        Item::Refused(_)
    ));
}

/// `SabioAstra` r4 #1797-3: an app original's files reach the core as
/// attachments, with or without text; one that cannot be read is said.
#[test]
fn a_web_submission_brings_its_files() {
    let dir = std::env::temp_dir().join(format!("entry-web-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut config = config();
    config.dir = dir.join("entry");
    config.flag_store = dir.join("flag.sqlite");
    let sha = daimon_engine_flag::stage_gateway_file(&config.flag_store, b"%PDF report").unwrap();
    let file =
        json!({"name": "r.pdf", "media_type": "application/pdf", "sha256": sha, "bytes": 11});
    let ask = |p: Value| item(&config, &entry(EntryPoint::Web, IngressKind::Human, p));
    // Text and a file.
    let Item::Original(o) = ask(json!({"text": "mirá esto", "client_id": "in-5", "files": [file]}))
    else {
        panic!("not an original")
    };
    assert_eq!(o.attachments.len(), 1);
    assert_eq!(o.attachments[0].name, "r.pdf");
    assert_eq!(o.attachments[0].digest, format!("sha256:{sha}"));
    assert_eq!(
        std::fs::read(config.attachments().join(&sha)).unwrap(),
        b"%PDF report"
    );
    assert_eq!(o.text, "mirá esto");
    // A file alone.
    let Item::Original(o) = ask(json!({"text": "", "client_id": "in-6", "files": [file]})) else {
        panic!("a file alone was refused")
    };
    assert_eq!((o.kind, o.attachments.len()), (InputKind::File, 1));
    // A file that cannot be read is said in the text.
    let gone =
        json!({"name": "x.txt", "media_type": "text/plain", "sha256": "0".repeat(64), "bytes": 1});
    let Item::Original(o) = ask(json!({"text": "y esto", "client_id": "in-7", "files": [gone]}))
    else {
        panic!("not an original")
    };
    assert!(o.attachments.is_empty());
    assert!(
        o.text.contains("x.txt") && o.text.contains("not read") && o.text.ends_with("y esto"),
        "{}",
        o.text
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `SabioAstra` r4 #1797-1: a typed `/resume` or `/stop` from the app is the
/// conversation's control, never a message held behind the pause.
#[test]
fn a_typed_app_control_is_a_control() {
    let ask = |text: &str| {
        item(
            &config(),
            &entry(
                EntryPoint::Web,
                IngressKind::Human,
                json!({"text": text, "client_id": "c"}),
            ),
        )
    };
    assert_eq!(ask("/resume"), Item::Control("resume".into()));
    assert_eq!(ask(" /stop "), Item::Control("stop".into()));
    assert_eq!(ask("/interrupt"), Item::Control("stop".into()));
    assert!(matches!(ask("siguiente"), Item::Original(_)));
    assert_eq!(
        item(
            &config(),
            &entry(
                EntryPoint::Web,
                IngressKind::Control,
                json!({"op": "resume"})
            )
        ),
        Item::Control("resume".into())
    );
    // SabioAstra r6 #1797-2: an interruption names the instant it was
    // asked, never a conversation Stop.
    assert_eq!(
        item(
            &config(),
            &entry(
                EntryPoint::Web,
                IngressKind::Control,
                json!({"op": "interrupt", "asked_at": 7})
            )
        ),
        Item::Interrupt(7)
    );
}

#[test]
fn a_message_routed_from_the_app_is_answered_at_its_origin() {
    let p = json!({"instruction": "i3", "dedup": "instruction:i3", "text": "para Rewrite",
                   "author": 100,
                   "return": {"surface": "web", "conversation": "100:1", "message": "in-3"}});
    let Item::Original(o) = item(
        &config(),
        &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
    ) else {
        panic!("not an original")
    };
    assert_eq!(o.dedup.as_deref(), Some("instruction:i3"));
    assert!(o.author.is_human());
    assert_eq!(
        o.return_address,
        ReturnAddress {
            surface: Surface::Web,
            conversation: "100:1".into(),
            message: Some("in-3".into())
        }
    );
}

#[test]
fn a_heartbeat_batch_is_the_heartbeats_and_shown_in_the_topic() {
    let p = json!({"heartbeat": {"return_id": "heartbeat:1:2:x", "revision": "r"},
                   "dedup": "heartbeat:heartbeat:1:2:x:r", "text": "batch"});
    let Item::Original(o) = item(
        &config(),
        &entry(EntryPoint::Heartbeat, IngressKind::Return, p),
    ) else {
        panic!("not an original")
    };
    assert_eq!(
        o.author,
        Author::Module {
            name: "heartbeat".into()
        }
    );
    assert_eq!(o.dedup.as_deref(), Some("heartbeat:heartbeat:1:2:x:r"));
    // Routine attention (#1823): a batch never ends a goal's wait.
    assert_eq!(o.wake, WakeClass::Routine);
    assert_eq!(o.return_address.surface, Surface::Telegram);
    assert_eq!(o.return_address.conversation, "100:8");
    let p = json!({"heartbeat": {}, "text": "batch"});
    assert!(matches!(
        item(
            &config(),
            &entry(EntryPoint::Heartbeat, IngressKind::Return, p)
        ),
        Item::Refused(_)
    ));
}

#[test]
fn a_tribe_request_is_the_humans_and_answered_in_the_topic() {
    let p = json!({"tribe": {"id": "a"}, "dedup": "tribu:a", "text": "@daimon hola"});
    let Item::Original(o) = item(&config(), &entry(EntryPoint::Matrix, IngressKind::Human, p))
    else {
        panic!("not an original")
    };
    assert_eq!(o.author, human(&config()));
    assert_eq!(o.surface, Surface::Matrix);
    assert_eq!(o.return_address.surface, Surface::Telegram);
    assert_eq!(o.dedup.as_deref(), Some("tribu:a"));
}

#[test]
fn empty_media_fields_are_not_media() {
    let mut u = update("plain");
    u["message"]["photo"] = json!([]);
    let Item::Original(o) = item(
        &config(),
        &entry(EntryPoint::Telegram, IngressKind::Human, u),
    ) else {
        panic!("not an original")
    };
    assert_eq!(o.text, "plain");
}

/// What its human gets and is told of a message with a file.
fn read(caption: &str, got: media::Got) -> (Option<Incoming>, Option<String>) {
    let mut u = raw_update("");
    u["message"]["text"] = Value::Null;
    u["message"]["caption"] = json!(caption);
    u["message"]["voice"] = json!({"file_id": "f"});
    let e = entry(EntryPoint::Telegram, IngressKind::Human, u);
    let Item::Media(message, brought) = item(&config(), &e) else {
        panic!("not a message with a file")
    };
    assert_eq!(message.dedup.as_deref(), Some("tg:7"));
    media::finish(*message, &brought, got)
}

#[test]
fn what_was_said_is_the_message_and_is_shown() {
    let said = || media::Got::Speech("hola".into(), None);
    let (message, told) = read("", said());
    let message = message.unwrap_or_else(|| panic!("nothing left"));
    assert_eq!(
        (message.text.as_str(), &message.kind),
        ("hola", &InputKind::VoiceTranscript)
    );
    assert_eq!(
        told.as_deref(),
        Some("Transcripción automática · Automatic voice transcript:\nhola")
    );
    let (message, _) = read("look", said());
    assert_eq!(message.map(|m| m.text).as_deref(), Some("look\nhola"));
}

#[test]
fn a_file_that_is_not_read_is_told_and_its_caption_kept() {
    let nothing = || media::Got::Nothing("no one hears".into());
    let (message, told) = read("", nothing());
    assert_eq!(message, None);
    assert_eq!(
        told.as_deref(),
        Some(
            "[No se pudo leer la nota de voz: no one hears.]\n[The voice was not read: no one hears.]"
        )
    );
    let (message, told) = read("look", nothing());
    let text = message.map(|m| m.text).unwrap_or_default();
    assert!(
        text.contains("not read: no one hears") && text.ends_with("\nlook"),
        "{text}"
    );
    assert!(told.is_some_and(|t| t.contains("Only its caption")));
}

/// A message and a bare /stop that an earlier pass reserved come before
/// the message after them. (That one is not claimed while the others
/// cannot be read: row 6 of `j_rewrite_entry.py`.)
#[test]
fn reserved_items_come_before_fresh_ones() {
    let mut s = FlagStore::memory().unwrap_or_else(|e| panic!("store: {e}"));
    let key = ConversationKey::new("100:8");
    s.assign(&key, Engine::New, 1)
        .unwrap_or_else(|e| panic!("assign: {e}"));
    let journal = [
        ("first", IngressKind::Human),
        ("/stop", IngressKind::Control),
        ("later", IngressKind::Human),
    ];
    for (n, (text, kind)) in (1..).zip(journal) {
        let mut u = update(text);
        u["update_id"] = json!(n);
        let dedup = format!("tg:{n}");
        s.admit(&key, Engine::Old, EntryPoint::Telegram, kind, &dedup, &u, 2)
            .unwrap_or_else(|e| panic!("journaled: {e}"));
    }
    let reserved = s.claim_conversation(Engine::New, &key, 3, 2);
    assert_eq!(reserved.map(|r| r.len()).ok(), Some(2));
    let (items, _) = gather(&mut s, &key).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(items.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(item(&config(), &items[1]), Item::Control("stop".into()));
}

/// Review r4, item 1: no answer from the host leaves the item pending
/// (applied again later), never a permanent refusal; a refusal by the
/// core settles it.
#[test]
fn no_answer_from_the_host_leaves_the_item_pending() {
    assert!(!settled(1, None));
    assert!(settled(1, Some(Ok(()))));
    assert!(settled(1, Some(Err(CoreError::Rejected("no".into())))));
}

/// A journaled alert, mailbox or heartbeat return is routine attention
/// (#1823): it never lifts a goal's brake or ends a goal's wait. A
/// human's message stays evidence.
#[test]
fn attention_returns_are_routine_and_answers_and_humans_evidence() {
    for (entry_point, payload) in [
        (
            EntryPoint::Alert,
            json!({"kind": "k", "source": "s", "text": "an alert", "dedup": "alert:k:s"}),
        ),
        (
            EntryPoint::Mailbox,
            json!({"return": "heartbeat_attention", "id": "h1", "text": "a batch", "dedup": "return:h:1"}),
        ),
        (
            EntryPoint::Heartbeat,
            json!({"text": "a heartbeat", "dedup": "heartbeat:1"}),
        ),
    ] {
        let Item::Original(o) = item(&config(), &entry(entry_point, IngressKind::Return, payload))
        else {
            panic!("not an original")
        };
        assert_eq!(o.wake, WakeClass::Routine, "{entry_point:?}");
        assert_eq!(o.return_address.surface, Surface::Internal);
    }
    for entry_point in [EntryPoint::SessionRequest, EntryPoint::A2a] {
        let Item::Original(o) = item(
            &config(),
            &entry(
                entry_point,
                IngressKind::Return,
                json!({"text": "an answer", "dedup": "return:s:1"}),
            ),
        ) else {
            panic!("not an original")
        };
        assert_eq!(o.wake, WakeClass::Evidence, "{entry_point:?}");
    }
    let Item::Original(o) = item(
        &config(),
        &entry(EntryPoint::Telegram, IngressKind::Human, update("hola")),
    ) else {
        panic!("not an original")
    };
    assert_eq!(o.wake, WakeClass::Evidence);
}

#[test]
fn a_message_routed_from_another_topic_is_the_humans_answered_here() {
    let p = json!({"instruction": "i4", "dedup": "instruction:i4", "text": "abrí la sala", "author": 100,
                   "route": {"from": "100:7", "from_name": "Integradora", "surface": "telegram",
                             "origin": {"surface": "telegram", "conversation": "100:7", "message": "55"},
                             "note": "es para la sala"}});
    let Item::Routed(o, Some(post)) = item(
        &config(),
        &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
    ) else {
        panic!("not routed here")
    };
    assert_eq!(o.dedup.as_deref(), Some("instruction:i4"));
    assert_eq!(
        o.author,
        Author::Human {
            id: HumanId::new("100")
        }
    );
    assert_eq!(o.surface, Surface::Telegram);
    // Answered in its own topic, not at the router.
    assert_eq!(o.return_address, home(&config(), None));
    assert!(
        o.text.contains("[Routed here by #Integradora (100:7)"),
        "{}",
        o.text
    );
    assert!(o.text.contains("\n\nabrí la sala"), "{}", o.text);
    assert!(
        o.text
            .contains("[Note from #Integradora, not the human's words: es para la sala]")
    );
    assert_eq!(post, "→ Routed from #Integradora\n\nabrí la sala");
    let env = o
        .envelope
        .as_ref()
        .map(|e| e.raw.clone())
        .unwrap_or_default();
    assert_eq!(env["origin"]["message"], "55");
}

#[test]
fn a_message_of_the_app_routed_by_the_general_is_answered_in_the_app() {
    let p = json!({"instruction": "i5", "dedup": "instruction:i5", "text": "dale", "author": "100",
                   "route": {"from": "100:7", "from_name": "Integradora", "surface": "web",
                             "origin": {"surface": "web", "conversation": "100:7", "message": "in-5"}},
                   "return": {"surface": "web", "conversation": "100:7", "message": "in-5"}});
    let Item::Routed(o, None) = item(
        &config(),
        &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
    ) else {
        panic!("not routed to the app")
    };
    assert_eq!(o.surface, Surface::Web);
    assert_eq!(
        o.return_address,
        ReturnAddress {
            surface: Surface::Web,
            conversation: "100:7".into(),
            message: Some("in-5".into())
        }
    );
}

#[test]
fn a_route_from_itself_or_of_no_named_human_is_refused() {
    let tg = json!({"surface": "telegram", "conversation": "100:7", "message": "55"});
    let routed = |from: &str, author: Value| {
        json!({"instruction": "i6", "text": "x", "author": author,
               "route": {"from": from, "surface": "telegram", "origin": tg}})
    };
    let mut no_author = routed("100:7", json!(100));
    no_author.as_object_mut().map(|o| o.remove("author"));
    for p in [
        routed("100:8", json!(100)),
        routed("", json!(100)),
        // SabioAstra 2967: a missing author is never the paired human.
        no_author,
        routed("100:7", Value::Null),
        routed("100:7", json!("")),
        routed("100:7", json!("someone")),
        routed("100:7", json!(-3)),
        json!({"instruction": "i6", "text": "x", "author": 100,
               "route": {"from": "100:7", "surface": "internal", "origin": tg}}),
    ] {
        assert!(
            matches!(
                item(
                    &config(),
                    &entry(EntryPoint::SessionRequest, IngressKind::Return, p.clone())
                ),
                Item::Refused(_)
            ),
            "{p}"
        );
    }
}

/// `SabioAstra` 2967: surface, origin and return say the same thing, or the
/// item reaches no surface (a Web route with no return was posted on
/// Telegram).
#[test]
fn a_route_whose_surface_origin_and_return_disagree_reaches_no_surface() {
    let web = json!({"surface": "web", "conversation": "100:7", "message": "in-5"});
    let tg = json!({"surface": "telegram", "conversation": "100:7", "message": "55"});
    let route = |surface: &str, origin: &Value, ret: Option<&Value>| {
        let mut p = json!({"instruction": "i7", "text": "x", "author": 100,
                           "route": {"from": "100:7", "surface": surface, "origin": origin}});
        if let Some(r) = ret {
            p["return"] = r.clone();
        }
        p
    };
    for p in [
        route("web", &web, None),
        route("web", &tg, Some(&web)),
        route("telegram", &tg, Some(&web)),
        route("telegram", &web, None),
        route("telegram", &Value::Null, None),
        json!({"instruction": "i7", "text": "x", "author": 100, "route": {"from": "100:7", "origin": tg}}),
    ] {
        assert!(
            matches!(
                item(
                    &config(),
                    &entry(EntryPoint::SessionRequest, IngressKind::Return, p.clone())
                ),
                Item::Refused(_)
            ),
            "{p}"
        );
    }
}

/// `SabioAstra` r2 (#1851): her receiving probes. A Web origin answered at
/// another app address, a return of only the surface, the author `"0"`, a
/// Telegram route with an empty origin or a Matrix origin, or one whose
/// origin is not its router: none reaches a surface. A Tribu message the
/// router answered at its Telegram home is still taken.
#[test]
fn a_route_is_answered_only_where_it_came_from() {
    let tg = json!({"surface": "telegram", "conversation": "100:7", "message": "55"});
    let web = json!({"surface": "web", "conversation": "100:7", "message": "in-5"});
    let routed = |surface: &str, author: Value, origin: Value, ret: Option<Value>| {
        let mut p = json!({"instruction": "i9", "text": "x", "author": author,
                           "route": {"from": "100:7", "surface": surface, "origin": origin}});
        if let Some(r) = ret {
            p["return"] = r;
        }
        p
    };
    for p in [
        routed(
            "web",
            json!(100),
            web.clone(),
            Some(json!({"surface": "web", "conversation": "100:9", "message": "in-88"})),
        ),
        routed(
            "web",
            json!(100),
            web.clone(),
            Some(json!({"surface": "web"})),
        ),
        routed(
            "web",
            json!(100),
            json!({"surface": "web", "conversation": "100:7"}),
            Some(json!({"surface": "web", "conversation": "100:7"})),
        ),
        routed("telegram", json!("0"), tg.clone(), None),
        routed("telegram", json!(0), tg.clone(), None),
        routed("telegram", json!(100), json!({}), None),
        routed(
            "telegram",
            json!(100),
            json!({"surface": "matrix", "conversation": "100:7", "message": "$e"}),
            None,
        ),
        routed(
            "telegram",
            json!(100),
            json!({"surface": "telegram", "conversation": "100:9", "message": "55"}),
            None,
        ),
    ] {
        assert!(
            matches!(
                item(
                    &config(),
                    &entry(EntryPoint::SessionRequest, IngressKind::Return, p.clone())
                ),
                Item::Refused(_)
            ),
            "{p}"
        );
    }
    let Item::Routed(o, Some(_)) = item(
        &config(),
        &entry(
            EntryPoint::SessionRequest,
            IngressKind::Return,
            routed("matrix", json!("100"), tg, None),
        ),
    ) else {
        panic!("a Tribu message answered at its router's Telegram home is taken")
    };
    assert_eq!(o.surface, Surface::Matrix);
}

#[test]
fn omitted_files_are_said_to_the_target() {
    let p = json!({"instruction": "i8", "text": "mirá esto", "author": 100,
                   "route": {"from": "100:7", "from_name": "Integradora", "surface": "telegram",
                             "origin": {"surface": "telegram", "conversation": "100:7", "message": "9"},
                             "files_omitted": 2}});
    let Item::Routed(o, _) = item(
        &config(),
        &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
    ) else {
        panic!("not routed")
    };
    assert!(
        o.text
            .contains("[The message brought 2 files, which the route did not carry.]"),
        "{}",
        o.text
    );
}
