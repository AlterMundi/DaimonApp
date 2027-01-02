use super::*;
use daimon_core::model::AuthorEvidence;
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

/// An update as the Gateway journals it: with `x_control` for a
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

/// An update journaled without the Gateway's recognition.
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
        Item::Resume {
            author: Author::Human {
                id: HumanId::new("100")
            },
            reply: home(&c, Some(41)),
            asked: None,
        }
    );
    assert_eq!(
        item(
            &c,
            &entry(EntryPoint::Web, IngressKind::Control, json!({"op": "stop"}))
        ),
        Item::Control("stop".into())
    );
}

/// Whoever reads the journal and the engine that applies it mean the same by a
/// Stop: what the sweep holds a conversation for is what stops it here.
#[test]
fn a_stop_is_the_same_for_the_journal_and_for_who_applies_it() {
    let c = config();
    let (telegram, web, human, control) = (
        EntryPoint::Telegram,
        EntryPoint::Web,
        IngressKind::Human,
        IngressKind::Control,
    );
    let said = |command: &str, args: &str| {
        recognized_update(command, json!({"command": command, "args": args}))
    };
    let typed = |text: &str| json!({"text": text, "client_id": "c", "author": 100});
    let id = "0199a1b2-0000-7000-8000-000000000001";
    let mut forwarded = said("/stop", "");
    forwarded["forwarded_origin"] = json!({"type": "user"});
    let mut spoken = typed("/stop");
    spoken["voice"] = json!(true);
    for (door, kind, payload, stops) in [
        (telegram, control, said("/stop", ""), true),
        (telegram, control, said("/stop", "  "), true),
        (telegram, control, said("/STOP", ""), true),
        (telegram, control, said("/interrupt", ""), true),
        (telegram, control, said("/stop", "status"), false),
        (
            telegram,
            control,
            said("/stop", &format!("status {id}")),
            false,
        ),
        (
            telegram,
            control,
            said("/stop", &format!("resume {id}")),
            false,
        ),
        (
            telegram,
            control,
            said("/interrupt", "and look at this"),
            false,
        ),
        (telegram, control, said("/status", ""), false),
        (telegram, control, forwarded, false),
        (
            telegram,
            control,
            recognized_update("stop everything", json!({"stop_phrase": true})),
            true,
        ),
        (telegram, human, update("stop everything"), false),
        (web, control, json!({"op": "stop"}), true),
        (web, control, json!({"op": "resume", "author": 100}), false),
        (web, human, typed(" /stop "), true),
        (web, human, typed("/interrupt@some_bot"), true),
        (web, human, typed(&format!("/stop status {id}")), false),
        (web, human, typed("/interrupt and look at this"), false),
        (web, human, typed("stop"), false),
        (web, human, spoken, false),
        (EntryPoint::Matrix, control, json!({"op": "stop"}), true),
        (EntryPoint::Matrix, human, typed("/stop"), false),
    ] {
        let e = entry(door, kind, payload);
        let applied = item(&c, &e) == Item::Control("stop".into());
        assert_eq!((e.is_stop(), applied), (stops, stops), "{e:?}");
    }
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
fn the_gateways_recognition_is_applied_as_it_is() {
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
        (" /fork", json!({"command": "/fork", "args": ""}), None),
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
            Some("resume") => assert!(matches!(got, Item::Resume { .. }), "{text}: {got:?}"),
            Some(op) => assert_eq!(got, Item::Control(op.into()), "{text}"),
            None => assert!(matches!(&got, Item::Unavailable(_)), "{text}: {got:?}"),
        }
    }
    // Without the Gateway's recognition, a command-looking text or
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
    // A control the Gateway did not name changes nothing.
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
    for text in ["/status all", "/pause@bot", "/fork"] {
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
            words: None,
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

/// The app's client says where it is and on what; nothing else is read into
/// it, and what is no plain name is not taken.
#[test]
fn an_app_original_keeps_what_its_client_said_of_itself() {
    let said = |entry_point: EntryPoint, kind: IngressKind, client: Value| {
        let p = json!({"text": "hola", "client_id": "in-1", "instruction": "i1", "author": 100,
                       "client": client, "return": {"surface": "web", "conversation": "100:1"}});
        let Item::Original(o) = item(&config(), &entry(entry_point, kind, p)) else {
            panic!("not an original")
        };
        let client = o.envelope.and_then(|e| e.client);
        client.map(|c| (c.surface, c.device))
    };
    let phone = json!({"surface": "daimonapp-web", "device": "phone"});
    let known = Some(("daimonapp-web".into(), Some("phone".into())));
    let web = |client| said(EntryPoint::Web, IngressKind::Human, client);
    assert_eq!(web(phone.clone()), known);
    assert_eq!(
        said(EntryPoint::SessionRequest, IngressKind::Return, phone),
        known
    );
    assert_eq!(
        web(json!({"surface": "holodeck"})),
        Some(("holodeck".into(), None))
    );
    assert_eq!(web(Value::Null), None);
    assert_eq!(web(json!({"surface": "web): forged\nline"})), None);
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
    // A message routed to this topic brings them the same way, with or
    // without text, each with the point the person marked on it.
    let marked = json!({"name": "selected-view-2.png", "media_type": "image/png", "sha256": sha, "bytes": 11,
                        "point": {"x": 20, "y": 10, "width": 200, "height": 100}});
    for text in ["/status", ""] {
        let p = json!({"instruction": "i1", "text": text, "author": 100, "files": [file, marked],
                       "return": {"surface": "web", "conversation": "100:1", "message": "in-8"}});
        let got = item(
            &config,
            &entry(EntryPoint::SessionRequest, IngressKind::Return, p),
        );
        let Item::Original(o) = got else {
            panic!("not an original: {got:?}")
        };
        let names: Vec<_> = o.attachments.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["r.pdf", "selected-view-2.png"]);
        assert!(
            o.text
                .contains("selected-view-2.png: x=20, y=10 of its 200 by 100 pixels")
                && o.text
                    .ends_with(if text.is_empty() { "picture.]" } else { text }),
            "{}",
            o.text
        );
    }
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
                json!({"text": text, "client_id": "c", "author": 100}),
            ),
        )
    };
    assert!(matches!(ask("/resume"), Item::Resume { .. }));
    assert_eq!(ask(" /stop "), Item::Control("stop".into()));
    assert_eq!(ask("/interrupt"), Item::Control("stop".into()));
    assert!(matches!(ask("siguiente"), Item::Original(_)));
    // With a file, or said in a recording, it is what it says.
    for more in [
        json!({"files": [{"name": "plan.pdf", "media_type": "application/pdf", "unread": "gone"}]}),
        json!({"voice": true}),
    ] {
        let mut p = json!({"text": "/interrupt", "client_id": "c", "author": 100});
        p.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        let read = item(&config(), &entry(EntryPoint::Web, IngressKind::Human, p));
        assert!(matches!(read, Item::Original(_)), "{read:?}");
    }
    assert!(matches!(
        item(
            &config(),
            &entry(
                EntryPoint::Web,
                IngressKind::Control,
                json!({"op": "resume", "author": 100})
            )
        ),
        Item::Resume { .. }
    ));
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
fn a_tribe_request_is_a_members_and_answered_in_the_topic() {
    let p = json!({"tribe": {"id": "a"}, "dedup": "tribu:a", "text": "@daimon hola"});
    let Item::Original(o) = item(&config(), &entry(EntryPoint::Matrix, IngressKind::Human, p))
    else {
        panic!("not an original")
    };
    // A member of the tribe, unnamed: kept under the member's own
    // identifier, never the paired human's, with no evidence said (an
    // earlier release reads it as someone who is not the paired human).
    assert_eq!(
        o.author,
        Author::Human {
            id: HumanId::new(daimon_core::model::TRIBE_MEMBER)
        }
    );
    assert_ne!(o.author, human(&config()));
    assert_eq!(o.surface, Surface::Matrix);
    assert_eq!(o.return_address.surface, Surface::Telegram);
    assert_eq!(o.dedup.as_deref(), Some("tribu:a"));
    assert_eq!(evidence_of(&o), None);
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
        s.admit(
            &key,
            Engine::Gateway,
            EntryPoint::Telegram,
            kind,
            &dedup,
            &u,
            2,
        )
        .unwrap_or_else(|e| panic!("journaled: {e}"));
    }
    let reserved = s.claim_conversation(Engine::New, &key, 3, 2);
    assert_eq!(reserved.map(|r| r.len()).ok(), Some(2));
    let (items, drained, rest) = gather(&mut s, &key).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(items.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!(item(&config(), &items[1]), Item::Control("stop".into()));
    assert!(drained && rest.is_empty());
    // More than it takes at a time: what is behind is seen, and not claimed.
    for n in 4..=60 {
        let mut u = update(if n == 60 { "/stop" } else { "more" });
        u["update_id"] = json!(n);
        let kind = if n == 60 {
            IngressKind::Control
        } else {
            IngressKind::Human
        };
        let dedup = format!("tg:{n}");
        s.admit(
            &key,
            Engine::Gateway,
            EntryPoint::Telegram,
            kind,
            &dedup,
            &u,
            2,
        )
        .unwrap_or_else(|e| panic!("journaled: {e}"));
    }
    let (items, drained, rest) = gather(&mut s, &key).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((items.len(), drained, rest.len()), (53, false, 7));
    let what: Vec<_> = rest.iter().map(|e| (e, item(&config(), e))).collect();
    assert_eq!(
        next_stop(what.iter()).map(|(e, op)| (e.seq, op)),
        Some((60, "stop"))
    );
    let next = s.claim_conversation(Engine::New, &key, 3, 50);
    assert_eq!(next.map(|n| n.len()).ok(), Some(7));
}

fn telegram_renew(args: &str, from: Option<i64>) -> Item {
    let mut u = recognized_update(
        &format!("/renew {args}"),
        json!({"command": "/renew", "args": args}),
    );
    match from {
        Some(id) => u["message"]["from"]["id"] = json!(id),
        None => {
            u["message"].as_object_mut().map(|m| m.remove("from"));
        }
    }
    item(
        &config(),
        &entry(EntryPoint::Telegram, IngressKind::Control, u),
    )
}

/// Review of #1872, item 1: only the paired human's own command renews,
/// recorded as his; another participant of the topic, or a sender that
/// cannot be verified, is told so where they wrote and nothing changes.
#[test]
fn only_the_paired_humans_renew_counts_as_his() {
    let c = config();
    let topic = home(&c, Some(41));
    assert_eq!(
        telegram_renew("the thread is stuck", Some(100)),
        Item::Renew {
            author: crate::human(&c),
            reason: "the thread is stuck".into(),
            reply: topic.clone(),
        }
    );
    for other in [Some(999), None] {
        let got = telegram_renew("", other);
        assert!(
            matches!(&got, Item::Tell(at, text) if *at == topic && text.starts_with("Only the paired human")),
            "{other:?}: {got:?}"
        );
    }
    // From the app: the sender the item names, never a default.
    let web = |payload: Value| item(&c, &entry(EntryPoint::Web, IngressKind::Control, payload));
    let paired = web(json!({"op": "renew", "reason": "stuck", "author": "100", "client_id": "w1"}));
    assert!(
        matches!(&paired, Item::Renew { author, reason, .. } if *author == crate::human(&c) && reason == "stuck"),
        "{paired:?}"
    );
    for payload in [
        json!({"op": "renew", "author": "999", "client_id": "w2"}),
        json!({"op": "renew", "client_id": "w3"}),
        json!({"text": "/renew", "author": "999", "client_id": "w4"}),
    ] {
        let kind = if payload["op"].is_string() {
            IngressKind::Control
        } else {
            IngressKind::Human
        };
        let got = item(&c, &entry(EntryPoint::Web, kind, payload.clone()));
        assert!(matches!(&got, Item::Tell(..)), "{payload}: {got:?}");
    }
}

/// Review of #1872, item 2: the reply goes where the command came from,
/// once, with the effect or the refusal: an app command is answered in the
/// app even after Telegram input, a Telegram one in its topic even after app
/// input, and the first command of a conversation is answered too.
#[test]
fn a_renewal_is_answered_once_where_it_was_asked() {
    use daimon_core::model::Surface;
    let c = config();
    let web_reply = |id: &str| ReturnAddress {
        surface: Surface::Web,
        conversation: c.conversation.id.clone(),
        message: Some(id.to_string()),
    };
    let open = || {
        let store = daimon_core::store::Store::memory().unwrap_or_else(|e| panic!("{e}"));
        let mut core = daimon_core::engine::Core::open(
            store,
            crate::core_config(&c),
            daimon_core::ids::Timestamp(1_000),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        crate::prepare(&mut core, &c, None).unwrap_or_else(|e| panic!("{e}"));
        core
    };
    let conv = ConversationId::new(&c.conversation.id);
    let notices = |core: &daimon_core::engine::Core| {
        core.observe()
            .deliveries
            .into_iter()
            .map(|d| (d.destination, d.text))
            .collect::<Vec<_>>()
    };
    // Applied as the entry applies it: once per journal item.
    let apply = |core: &mut daimon_core::engine::Core, key: &str, what: Item, at: u64| {
        let Item::Renew {
            author,
            reason,
            reply,
        } = what
        else {
            panic!("{what:?}")
        };
        core.apply_once(daimon_core::ids::Timestamp(at), key, |core, now| {
            core.renew_or_tell(now, &conv, author, &reason, reply)
        })
        .unwrap_or_else(|e| panic!("{e}"));
    };
    let web_renew = |id: &str| {
        item(
            &c,
            &entry(
                EntryPoint::Web,
                IngressKind::Control,
                json!({"op": "renew", "reason": "stuck", "author": "100", "client_id": id}),
            ),
        )
    };
    // The first command of a conversation, from the app: one reply, there.
    let mut core = open();
    apply(&mut core, "j1", web_renew("w1"), 2_000);
    apply(&mut core, "j1", web_renew("w1"), 2_001);
    let told = notices(&core);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, web_reply("w1"));
    assert!(told[0].1.starts_with("Session renewed") && told[0].1.ends_with("Reason: stuck"));
    // After Telegram input, an app command is still answered in the app...
    let Item::Original(o) = item(
        &c,
        &entry(EntryPoint::Telegram, IngressKind::Human, update("hola")),
    ) else {
        panic!("not an original")
    };
    core.receive(daimon_core::ids::Timestamp(3_000), *o)
        .unwrap_or_else(|e| panic!("{e}"));
    let before = notices(&core).len();
    apply(&mut core, "j2", web_renew("w2"), 4_000);
    let told = notices(&core);
    assert_eq!(told.len(), before + 1, "{told:?}");
    assert_eq!(told[before].0, web_reply("w2"));
    // ...and after app input (the latest human original is the app's) a
    // Telegram command is answered in its topic.
    let p = json!({"text": "desde la app", "client_id": "in-9", "author": 100,
                   "audience": null, "submit": "{}", "private_host_access": false});
    let Item::Original(o) = item(&c, &entry(EntryPoint::Web, IngressKind::Human, p)) else {
        panic!("not an original")
    };
    core.receive(daimon_core::ids::Timestamp(4_500), *o)
        .unwrap_or_else(|e| panic!("{e}"));
    let before = notices(&core).len();
    apply(&mut core, "j3", telegram_renew("", Some(100)), 5_000);
    let told = notices(&core);
    assert_eq!(told.len(), before + 1, "{told:?}");
    assert_eq!(told[before].0, home(&c, Some(41)));
    // A renewal another entry point journals is not the human's.
    assert!(matches!(
        item(
            &c,
            &entry(
                EntryPoint::Matrix,
                IngressKind::Control,
                json!({"op": "renew", "reason": "stuck", "author": "100", "client_id": "m1"}),
            ),
        ),
        Item::Refused(_)
    ));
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

fn evidence_of(o: &Incoming) -> Option<AuthorEvidence> {
    o.envelope.as_ref().and_then(|e| e.author)
}

const CARRIED: Option<AuthorEvidence> = Some(AuthorEvidence::Carried);
const PRESUMED: Option<AuthorEvidence> = Some(AuthorEvidence::Presumed);

/// "Authenticated" only where the door carried an id: a web submission
/// without an author is the paired human presumed, and says so; a web
/// submission with its author does not; a Tribu mention is a member of the
/// tribe, never presumed.
#[test]
fn an_author_the_door_did_not_carry_is_presumed() {
    let original_as = |entry_point, kind, p: Value| {
        let Item::Original(o) = item(&config(), &entry(entry_point, kind, p)) else {
            panic!("not an original")
        };
        o
    };
    let original = |entry_point, p: Value| original_as(entry_point, IngressKind::Human, p);
    let without = original(
        EntryPoint::Web,
        json!({"text": "hola", "client_id": "in-1"}),
    );
    assert_eq!(without.author, human(&config()));
    assert_eq!(evidence_of(&without), PRESUMED);
    assert!(without.envelope.as_ref().is_some_and(|e| e.raw.is_null()));
    let routed = |author: Value| {
        original_as(
            EntryPoint::SessionRequest,
            IngressKind::Return,
            json!({"instruction": "i3", "dedup": "instruction:i3", "text": "para Rewrite",
                   "author": author, "return": {"surface": "web", "conversation": "100:1"}}),
        )
    };
    assert_eq!(evidence_of(&routed(Value::Null)), PRESUMED);
    assert_eq!(evidence_of(&routed(json!(100))), CARRIED);
    let with = original(
        EntryPoint::Web,
        json!({"text": "hola", "client_id": "in-2", "author": 100}),
    );
    assert_eq!(with.author, human(&config()));
    assert_eq!(evidence_of(&with), CARRIED);
    assert!(with.envelope.as_ref().is_some_and(|e| e.raw.is_null()));
    let tribe = original(
        EntryPoint::Matrix,
        json!({"tribe": {"id": "a"}, "dedup": "tribu:a", "text": "@daimon hola"}),
    );
    assert_eq!(evidence_of(&tribe), None);
    assert_ne!(tribe.author, human(&config()));
    // Telegram carries `from`: authenticated; without it, presumed.
    let telegram = original(EntryPoint::Telegram, update("plain"));
    assert_eq!(evidence_of(&telegram), CARRIED);
    // A stranger the door carried: carried, and their own id.
    let mut u = update("plain");
    u["message"]["from"]["id"] = json!(999);
    let stranger = original(EntryPoint::Telegram, u);
    assert_eq!(evidence_of(&stranger), CARRIED);
    assert_eq!(
        stranger.author,
        Author::Human {
            id: HumanId::new("999")
        }
    );
    let mut u = update("plain");
    u["message"]["from"] = Value::Null;
    assert_eq!(evidence_of(&original(EntryPoint::Telegram, u)), PRESUMED);
}

/// The owner's sleep harvest (DMK session harvest): a closed-list module,
/// accepted only through the owner socket entry point. Its question is
/// routine attention (it never lifts a goal's brake) and its answer is
/// internal: no person's surface is addressed, so nothing is published as
/// if someone had asked.
#[test]
fn a_harvest_question_is_the_harvests_routine_and_internal() {
    let payload =
        json!({"module": "harvest", "text": "What did you learn?", "dedup": "harvest:r1"});
    let Item::Original(o) = item(
        &config(),
        &entry(
            EntryPoint::OwnerSocket,
            IngressKind::Return,
            payload.clone(),
        ),
    ) else {
        panic!("not an original")
    };
    assert_eq!(
        o.author,
        Author::Module {
            name: "harvest".into()
        }
    );
    assert_eq!(o.wake, WakeClass::Routine);
    assert_eq!(o.surface, Surface::Internal);
    assert_eq!(o.return_address.surface, Surface::Internal);
    assert_eq!(o.return_address.message, None);
    assert_eq!(o.dedup.as_deref(), Some("harvest:r1"));
    // The name is not taken from any other entry point: there it is an
    // ordinary return, never the harvest's.
    for other in [
        EntryPoint::Alert,
        EntryPoint::Mailbox,
        EntryPoint::Heartbeat,
        EntryPoint::Web,
        EntryPoint::SessionRequest,
        EntryPoint::A2a,
    ] {
        let Item::Original(o) = item(
            &config(),
            &entry(other, IngressKind::Return, payload.clone()),
        ) else {
            panic!("not an original")
        };
        assert_eq!(
            o.author,
            Author::Module {
                name: "return, on somebody else's words".into()
            },
            "{other:?}"
        );
        assert_eq!(o.return_address.surface, Surface::Internal, "{other:?}");
    }
    // Any other name through the owner socket is a plain return, not routine.
    let Item::Original(o) = item(
        &config(),
        &entry(
            EntryPoint::OwnerSocket,
            IngressKind::Return,
            json!({"module": "Harvest", "text": "x", "dedup": "x:1"}),
        ),
    ) else {
        panic!("not an original")
    };
    assert_eq!(
        o.author,
        Author::Module {
            name: "return, on somebody else's words".into()
        }
    );
    assert_eq!(o.wake, WakeClass::Evidence);
}

fn telegram_goal(args: &str, from: Option<i64>) -> Item {
    let mut u = recognized_update(
        &format!("/goal {args}"),
        json!({"command": "/goal", "args": args}),
    );
    match from {
        Some(id) => u["message"]["from"]["id"] = json!(id),
        None => {
            u["message"].as_object_mut().map(|m| m.remove("from"));
        }
    }
    item(
        &config(),
        &entry(EntryPoint::Telegram, IngressKind::Control, u),
    )
}

/// `/goal` reads its arguments as the Gateway does: trimmed, keywords in
/// any case, the old clear aliases, `edit OBJECTIVE`; `edit` alone is told.
#[test]
fn goal_arguments_are_read_as_the_gateway_reads_them() {
    let goal = |args: &str| match telegram_goal(args, Some(100)) {
        Item::Goal { op, author, .. } => {
            assert_eq!(author, Some(crate::human(&config())));
            Ok(op)
        }
        Item::Tell(_, text) => Err(text),
        other => panic!("{other:?}"),
    };
    assert_eq!(goal(""), Ok(HumanGoal::Show));
    assert_eq!(goal("pause"), Ok(HumanGoal::Pause));
    assert_eq!(goal("Resume"), Ok(HumanGoal::Resume));
    for clear in ["clear", "stop", "off", "reset", "none", "CANCEL"] {
        assert_eq!(goal(clear), Ok(HumanGoal::Clear), "{clear}");
    }
    assert_eq!(goal("ship it"), Ok(HumanGoal::Set("ship it".into())));
    assert_eq!(goal("edit  ship it "), Ok(HumanGoal::Set("ship it".into())));
    assert!(goal("edit").is_err_and(|t| t.contains("Nothing was changed")));
    assert!(goal(&"x".repeat(4_001)).is_err());
}

/// `SabioAstra` #1881-5: only the keywords are folded; the objective is kept
/// exactly as written, through each route (Telegram, typed in the app, the
/// app's control).
#[test]
fn the_objective_keeps_its_case_on_every_route() {
    let c = config();
    let set = |i: Item| match i {
        Item::Goal {
            op: HumanGoal::Set(objective),
            ..
        } => objective,
        other => panic!("{other:?}"),
    };
    for (args, want) in [
        ("Check /Data/Foo", "Check /Data/Foo"),
        ("EDIT Check /Data/Foo ", "Check /Data/Foo"),
        ("edit  Ship README.md", "Ship README.md"),
    ] {
        assert_eq!(set(telegram_goal(args, Some(100))), want, "telegram {args}");
        let typed = item(
            &c,
            &entry(
                EntryPoint::Web,
                IngressKind::Human,
                json!({"text": format!("/goal {args}"), "client_id": "c", "author": 100}),
            ),
        );
        assert_eq!(set(typed), want, "typed {args}");
        let control = item(
            &c,
            &entry(
                EntryPoint::Web,
                IngressKind::Control,
                json!({"op": "goal", "args": args, "client_id": "c", "author": 100}),
            ),
        );
        assert_eq!(set(control), want, "control {args}");
    }
}

/// Only the paired human changes the goal; another person, or a sender the
/// door did not carry, is told where they asked and nothing changes. Anyone
/// may see it. From the app: the sender the item names, never a default.
#[test]
fn only_the_paired_human_changes_the_goal() {
    let c = config();
    let topic = home(&c, Some(41));
    for other in [Some(999), None] {
        for args in ["resume", "pause", "clear", "ship it"] {
            let got = telegram_goal(args, other);
            assert!(
                matches!(&got, Item::Tell(at, text) if *at == topic && text.starts_with("Only the paired human")),
                "{other:?} {args}: {got:?}"
            );
        }
        assert!(matches!(
            telegram_goal("", other),
            Item::Goal {
                op: HumanGoal::Show,
                ..
            }
        ));
    }
    let web = |kind, payload: Value| item(&c, &entry(EntryPoint::Web, kind, payload));
    for (kind, payload) in [
        (
            IngressKind::Control,
            json!({"op": "goal", "args": "resume", "author": "100", "client_id": "w1"}),
        ),
        (
            IngressKind::Human,
            json!({"text": "/goal resume", "author": 100, "client_id": "w2"}),
        ),
        (
            IngressKind::Human,
            json!({"text": "/GOAL   resume ", "author": 100, "client_id": "w3"}),
        ),
    ] {
        let got = web(kind, payload.clone());
        assert!(
            matches!(&got, Item::Goal { op: HumanGoal::Resume, reply, .. } if reply.surface == Surface::Web),
            "{payload}: {got:?}"
        );
    }
    for (kind, payload) in [
        (
            IngressKind::Control,
            json!({"op": "goal", "args": "resume", "author": "999", "client_id": "w4"}),
        ),
        (
            IngressKind::Control,
            json!({"op": "goal", "args": "resume", "client_id": "w5"}),
        ),
        (
            IngressKind::Human,
            json!({"text": "/goal resume", "client_id": "w6"}),
        ),
    ] {
        let got = web(kind, payload.clone());
        assert!(matches!(&got, Item::Tell(..)), "{payload}: {got:?}");
    }
    // Another entry point does not speak for the human.
    assert!(matches!(
        item(
            &c,
            &entry(
                EntryPoint::Matrix,
                IngressKind::Control,
                json!({"op": "goal", "args": "resume", "author": "100", "client_id": "m1"})
            )
        ),
        Item::Refused(_)
    ));
}

/// Applied as the entry applies it (once per journal item, also when the
/// item is applied again after a crash): the real result, answered where it
/// was asked; the conversation's Resume says what became of its goal.
#[test]
fn goal_commands_are_answered_once_with_what_they_did() {
    let c = config();
    let store = daimon_core::store::Store::memory().unwrap_or_else(|e| panic!("{e}"));
    let mut core = daimon_core::engine::Core::open(
        store,
        crate::core_config(&c),
        daimon_core::ids::Timestamp(1_000),
    )
    .unwrap_or_else(|e| panic!("{e}"));
    crate::prepare(&mut core, &c, None).unwrap_or_else(|e| panic!("{e}"));
    let conv = ConversationId::new(&c.conversation.id);
    let mut at = 2_000;
    let mut run = |core: &mut daimon_core::engine::Core, key: &str, what: Item| -> Vec<String> {
        at += 1_000;
        let before = core.observe().deliveries.len();
        let now = daimon_core::ids::Timestamp(at);
        match what {
            Item::Goal { author, op, reply } => core.apply_once(now, key, |core, now| {
                apply_goal(core, now, &c, &conv, op, author, reply)
            }),
            Item::Resume { author, reply, .. } => core.apply_once(now, key, |core, now| {
                resume_and_tell_goal(core, now, &conv, &author, reply, None)
            }),
            Item::Control(op) => core.apply_once(now, key, |core, now| {
                control(
                    core,
                    now,
                    &conv,
                    &op,
                    &crate::human(&c),
                    AuthorEvidence::Carried,
                )
            }),
            other => panic!("{other:?}"),
        }
        .unwrap_or_else(|e| panic!("{e}"));
        core.observe().deliveries[before..]
            .iter()
            .map(|d| d.text.clone())
            .collect()
    };
    let told = run(&mut core, "j1", telegram_goal("", Some(100)));
    assert!(
        told == ["No goal is set. /goal OBJECTIVE sets one. Nothing was changed."],
        "{told:?}"
    );
    let told = run(&mut core, "j2", telegram_goal("resume", Some(100)));
    assert!(told[0].starts_with("No goal is set"), "{told:?}");
    // No session is open in this unit core: told, nothing set.
    let told = run(&mut core, "j3", telegram_goal("ship it", Some(100)));
    assert!(told.len() == 1, "{told:?}");
    // The same journal item again (a crash after it was applied): nothing more.
    let told = run(&mut core, "j3", telegram_goal("ship it", Some(100)));
    assert!(told.is_empty(), "{told:?}");
    // A Resume is answered too with no goal, stopped or not (review of
    // 0f794d9b, 1), and once.
    let resume = |id: &str| {
        let p = json!({"text": "/RESUME", "client_id": id, "author": 100});
        item(&c, &entry(EntryPoint::Web, IngressKind::Human, p))
    };
    run(&mut core, "j3b", telegram_goal("clear", Some(100)));
    let told = run(&mut core, "j4", resume("r1"));
    assert!(
        told.len() == 1 && told[0].starts_with("Nothing to resume"),
        "{told:?}"
    );
    run(&mut core, "j5", Item::Control("stop".into()));
    assert_eq!(run(&mut core, "j6", resume("r2")), ["Resumed."]);
    assert!(run(&mut core, "j6", resume("r2")).is_empty());
}

/// A `/resume` counts from when it was written: read after a pause of
/// everything that the person ordered later, it does not end it here, and the
/// person is told so.
#[test]
fn a_resume_from_before_a_pause_does_not_end_it() {
    use daimon_core::ids::Timestamp;
    let c = config();
    let store = daimon_core::Store::memory().unwrap_or_else(|e| panic!("{e}"));
    let at = Timestamp(2_000_000);
    let mut core = daimon_core::Core::open(store, crate::core_config(&c), at)
        .unwrap_or_else(|e| panic!("{e}"));
    crate::prepare(&mut core, &c, None).unwrap_or_else(|e| panic!("{e}"));
    let conv = ConversationId::new(&c.conversation.id);
    let row = daimon_core::engine::PauseRow {
        order: Order::telegram(at, 9),
        since: at,
        until: at.plus(900_000),
    };
    core.set_pause(at, &conv, Some(row))
        .unwrap_or_else(|e| panic!("{e}"));
    let mut resume = |sent: Option<u64>| {
        let mut u = update("/resume");
        if let Some(sent) = sent {
            u["message"]["date"] = json!(sent);
        }
        // Read by the entry a minute after the order.
        let read = Timestamp(2_060_000);
        let entry = entry(EntryPoint::Telegram, IngressKind::Control, u);
        let Item::Resume {
            author,
            reply,
            asked,
        } = dated(item(&c, &entry), read.0)
        else {
            panic!("not a Resume");
        };
        resume_and_tell_goal(&mut core, read, &conv, &author, reply, asked)
            .unwrap_or_else(|e| panic!("{e}"));
        let told = core.observe().deliveries.last().map(|d| d.text.clone());
        (core.paused(&conv), told.unwrap_or_default())
    };
    // Of the same second: update 7 is from before 9.
    let (paused, told) = resume(Some(2_000));
    assert!(paused, "{told}");
    assert!(
        told.starts_with("Nothing was changed: you paused everything after you wrote this"),
        "{told}"
    );
    // With no date, it was written when it was taken.
    let (paused, told) = resume(None);
    assert!(
        !paused && told.starts_with("Resumed: this conversation"),
        "{told}"
    );
}

/// A Stop is told once to whoever asked it, wherever the conversation's own
/// notices go (review of 3c7895f4, 1).
#[test]
fn a_stop_is_told_once_where_it_was_asked() {
    use daimon_core::ids::Timestamp;
    use daimon_core::model::Surface;
    let c = config();
    let conv = ConversationId::new(&c.conversation.id);
    let app = ReturnAddress {
        surface: Surface::Web,
        conversation: "100:1".into(),
        message: Some("a1".into()),
    };
    let telegram = home(&c, Some(41));
    for last_message in [None, Some(app.clone()), Some(telegram.clone())] {
        for asked in [&app, &telegram] {
            let store = daimon_core::store::Store::memory().unwrap_or_else(|e| panic!("{e}"));
            let mut core = daimon_core::Core::open(store, crate::core_config(&c), Timestamp(1))
                .unwrap_or_else(|e| panic!("{e}"));
            crate::prepare(&mut core, &c, None).unwrap_or_else(|e| panic!("{e}"));
            if let Some(to) = last_message.clone() {
                let message = incoming(&c, crate::human(&c), to.surface, "hi", to, "m1".into());
                core.receive(Timestamp(2), message)
                    .unwrap_or_else(|e| panic!("{e}"));
            }
            for (now, start) in [(3, "Stopped. "), (4, "Already stopped. ")] {
                let before = core.observe().deliveries.len();
                let key = format!("j{now}");
                let (by, at) = (crate::human(&c), AuthorEvidence::Carried);
                let to = Some(asked.clone());
                apply_control(&mut core, Timestamp(now), &key, &conv, "stop", &by, at, to)
                    .unwrap_or_else(|e| panic!("{e}"));
                if !core
                    .applied(&told_key(&key))
                    .unwrap_or_else(|e| panic!("{e}"))
                {
                    match stop_answer(&core, &conv, asked) {
                        Ok(Some(text)) => {
                            let told = core.notify(Timestamp(now), asked.clone(), text);
                            assert!(told.is_ok(), "{told:?}");
                        }
                        Ok(None) => {}
                        Err(text) => panic!("nothing runs here: {text}"),
                    }
                }
                let seen = core.observe().deliveries;
                let told: Vec<_> = seen[before..]
                    .iter()
                    .filter(|d| d.destination.surface == asked.surface)
                    .collect();
                assert!(
                    told.len() == 1 && told[0].text.starts_with(start),
                    "{last_message:?} {asked:?}: {seen:?}"
                );
            }
        }
    }
}

/// Every spelling of a command is the same command (the Gateway's
/// `normalize_command`), and a Stop is never one the entry does not know.
#[test]
fn a_typed_command_is_read_in_any_spelling() {
    let ask = |text: &str| {
        let p = json!({"text": text, "client_id": "c", "author": 100});
        item(&config(), &entry(EntryPoint::Web, IngressKind::Human, p))
    };
    for text in ["/resume", " /RESUME ", "/Resume@some_bot", "//resume"] {
        assert!(matches!(ask(text), Item::Resume { .. }), "{text}");
    }
    for text in ["/stop", "/STOP", "/Interrupt", "/stop@some_bot"] {
        assert_eq!(ask(text), Item::Control("stop".into()), "{text}");
    }
    assert!(matches!(ask("/STATUS"), Item::Status { .. }));
    assert!(matches!(ask("resume"), Item::Original(_)));
}

/// The answer names the revision, who paused it, and what holds the goal.
#[test]
fn the_goal_answers_say_what_happened() {
    use daimon_core::engine::{GoalChange, GoalReport};
    use daimon_core::model::{Goal, GoalStatus, Spend};
    let c = config();
    let goal = |status, paused_by: Option<Author>| Goal {
        conversation: ConversationId::new("100:8"),
        session: daimon_core::ids::SessionId::new("s"),
        objective: "ship it".into(),
        revision: 7,
        status,
        paused_by,
        budget: None,
        accounting: Spend::default(),
        native_goal_ref: None,
        updated_by: crate::human(&c),
        updated_at: daimon_core::ids::Timestamp(1),
        braked: None,
        waiting: None,
        woken: None,
        decided_at: None,
    };
    let report = |change, g, stopped, running, goes_on| GoalReport {
        change,
        goal: Some(g),
        stopped,
        running,
        braked: false,
        goes_on,
        dormant: false,
        away: false,
        for_another: false,
    };
    let a = |r| goal_answer(&c, &r);
    let kept = a(GoalReport {
        dormant: true,
        ..report(
            GoalChange::Shown,
            goal(GoalStatus::Active, None),
            false,
            false,
            false,
        )
    });
    assert!(
        kept.contains("/goal resume starts it") && !kept.contains("/goal pause"),
        "{kept}"
    );
    // Somebody else wrote last: a /goal of the person's says what it is not.
    let set = |for_another| {
        a(GoalReport {
            for_another,
            ..report(
                GoalChange::Set,
                goal(GoalStatus::Active, None),
                false,
                false,
                true,
            )
        })
    };
    assert!(set(true).starts_with(&set(false)) && set(true).ends_with("a /goal is not enough."));
    // No worker runs: what it says of the goal is what will happen.
    let away = |change| {
        let on = change == GoalChange::Resumed;
        a(GoalReport {
            away: true,
            ..report(change, goal(GoalStatus::Active, None), false, false, on)
        })
    };
    let shown = away(GoalChange::Shown);
    assert!(
        shown.contains(
            "no session is open now: /goal resume makes sure that it goes on (revision 7)"
        ),
        "{shown}"
    );
    assert_eq!(
        away(GoalChange::Resumed),
        "Goal resumed at revision 7. It goes on by itself once the session is open again."
    );
    let shown = a(report(
        GoalChange::Shown,
        goal(GoalStatus::Paused, Some(crate::human(&c))),
        false,
        false,
        false,
    ));
    assert!(
        shown.contains("paused (revision 7, paused by the paired human)")
            && shown.contains("/goal resume"),
        "{shown}"
    );
    assert_eq!(
        a(report(
            GoalChange::Resumed,
            goal(GoalStatus::Active, None),
            false,
            false,
            true
        )),
        "Goal resumed at revision 7. It goes on now."
    );
    assert!(
        a(report(
            GoalChange::Resumed,
            goal(GoalStatus::Active, None),
            true,
            false,
            true
        ))
        .contains("send /resume too")
    );
    assert!(
        a(report(
            GoalChange::Resumed,
            goal(GoalStatus::Active, None),
            false,
            true,
            true
        ))
        .contains("when the current turn ends")
    );
    assert!(
        a(report(
            GoalChange::NotPaused,
            goal(GoalStatus::Active, None),
            false,
            false,
            false
        ))
        .starts_with("Nothing was paused")
    );
}

/// `SabioAstra` #1881-1: the conversation's Resume (which may resume the goal
/// the Stop paused) needs the paired human's evidence on every door: the
/// Telegram sender, the author the app names. Anyone else, or no sender, is
/// told, and nothing changes; no other entry point speaks for the human.
#[test]
fn only_the_paired_human_resumes() {
    use daimon_core::model::Surface;
    let c = config();
    let tg = |from: Option<i64>| {
        let mut u = recognized_update("/resume", json!({"command": "/resume", "args": ""}));
        match from {
            Some(id) => u["message"]["from"]["id"] = json!(id),
            None => {
                u["message"].as_object_mut().map(|m| m.remove("from"));
            }
        }
        item(&c, &entry(EntryPoint::Telegram, IngressKind::Control, u))
    };
    let typed = |author: Value| {
        let mut p = json!({"text": "/resume", "client_id": "c"});
        if !author.is_null() {
            p["author"] = author;
        }
        item(&c, &entry(EntryPoint::Web, IngressKind::Human, p))
    };
    let control = |at: EntryPoint, author: Value| {
        let mut p = json!({"op": "resume"});
        if !author.is_null() {
            p["author"] = author;
        }
        item(&c, &entry(at, IngressKind::Control, p))
    };
    let paired = Author::Human {
        id: HumanId::new("100"),
    };
    let told = |i: &Item| matches!(i, Item::Tell(_, text) if text.starts_with("Only the paired human can resume"));
    // The paired human, recorded as theirs and answered where they asked.
    assert_eq!(
        tg(Some(100)),
        Item::Resume {
            author: paired.clone(),
            reply: home(&c, Some(41)),
            asked: None,
        }
    );
    assert!(
        matches!(typed(json!(100)), Item::Resume { author, reply, .. }
        if author == paired && reply.surface == Surface::Web)
    );
    assert!(
        matches!(control(EntryPoint::Web, json!("100")), Item::Resume { author, .. }
        if author == paired)
    );
    // Anyone else, or no sender: told, nothing changes.
    for i in [
        tg(Some(999)),
        tg(None),
        typed(json!(999)),
        typed(Value::Null),
        control(EntryPoint::Web, json!(999)),
        control(EntryPoint::Web, Value::Null),
    ] {
        assert!(told(&i), "{i:?}");
    }
    // No other entry point names the paired human.
    assert!(matches!(
        control(EntryPoint::Mailbox, json!(100)),
        Item::Refused(_)
    ));
}

/// One path per command, on every surface: asked on Telegram, typed in the
/// app with no Topic selected, typed with this Topic selected (the Gateway
/// routes it as an instruction) or as the app's control, `/status` and
/// `/goal` are the same command, answered where they were asked.
#[test]
fn a_command_is_the_same_on_telegram_and_in_the_app() {
    use daimon_core::model::Surface;
    let c = config();
    let web = |message: Option<&str>| ReturnAddress {
        surface: Surface::Web,
        conversation: "100:1".into(),
        message: message.map(String::from),
    };
    let back = |id: &str| json!({"surface": "web", "conversation": "100:1", "message": id});
    let typed =
        |text: &str| json!({"text": text, "client_id": "a1", "author": 100, "return": back("a1")});
    let selected = |text: &str| {
        json!({"text": text, "instruction": "i9", "dedup": "instruction:i9", "author": 100,
               "return": back("a2")})
    };
    let app = |kind, payload| item(&c, &entry(EntryPoint::Web, kind, payload));
    let routed = |text: &str| {
        let e = entry(
            EntryPoint::SessionRequest,
            IngressKind::Return,
            selected(text),
        );
        item(&c, &e)
    };
    let at = |reply| Item::Status { own: true, reply };
    // As the Gateway journals one typed with this Topic selected.
    let recognized = |name: &str, args: &str| {
        let p = json!({"op": "command", "command": name, "args": args, "author": 100,
                       "client_id": "a4", "return": back("a4")});
        app(IngressKind::Control, p)
    };
    assert_eq!(recognized("/status", ""), at(web(Some("a4"))));
    assert!(matches!(
        recognized("/goal", "pause"),
        Item::Goal {
            op: HumanGoal::Pause,
            ..
        }
    ));
    assert!(matches!(recognized("/fork", "x"), Item::Tell(reply, text)
        if reply == web(Some("a4")) && text.starts_with("The command /fork x is not available")));
    let control = json!({"command": "/status", "args": ""});
    assert_eq!(
        item(
            &c,
            &entry(
                EntryPoint::Telegram,
                IngressKind::Control,
                recognized_update("/status", control)
            )
        ),
        at(home(&c, Some(41)))
    );
    for text in ["/status", " /Status "] {
        assert_eq!(app(IngressKind::Human, typed(text)), at(web(Some("a1"))));
        assert_eq!(routed(text), at(web(Some("a2"))), "{text}");
    }
    let paired = Some(crate::human(&c));
    assert_eq!(
        routed("/goal pause"),
        Item::Goal {
            author: paired,
            op: HumanGoal::Pause,
            reply: web(Some("a2")),
        }
    );
    assert!(matches!(routed("/renew stuck"), Item::Renew { reason, .. } if reason == "stuck"));
    // Words about a command are words.
    for text in ["what does /status say?", "/status of the build?", "status"] {
        assert!(matches!(routed(text), Item::Original(_)), "{text}");
        assert!(
            matches!(app(IngressKind::Human, typed(text)), Item::Original(_)),
            "{text}"
        );
    }
    // No other entry point speaks for the human.
    let e = entry(
        EntryPoint::Mailbox,
        IngressKind::Control,
        json!({"op": "goal", "args": "clear"}),
    );
    assert!(matches!(item(&c, &e), Item::Refused(_)));
}

/// `/model`, `/effort` (also `/think`), `/rename` and `/new` (also
/// `/clear`) change the conversation only for its paired human, whatever surface they come from,
/// and `/pending` tells what waits for them to them alone;
/// anyone may see the model. Each is the same command on Telegram, typed in
/// the app and with this Topic selected there.
#[test]
fn only_the_paired_human_changes_model_name_or_session() {
    type Door<'a> = &'a dyn Fn(Value, &str, &str) -> Item;
    let c = config();
    let web = |author: Value, name: &str, args: &str| {
        let p = json!({"op": "command", "command": name, "args": args, "author": author,
                       "client_id": "a1", "return": {"surface": "web", "conversation": "100:1", "message": "a1"}});
        item(&c, &entry(EntryPoint::Web, IngressKind::Control, p))
    };
    let typed = |author: Value, name: &str, args: &str| {
        let p = json!({"text": format!("{name} {args}"), "author": author, "client_id": "a2"});
        item(&c, &entry(EntryPoint::Web, IngressKind::Human, p))
    };
    let telegram = |author: Value, name: &str, args: &str| {
        let control = json!({"command": name, "args": args});
        let mut u = recognized_update(&format!("{name} {args}"), control);
        u["message"]["from"]["id"] = author;
        item(&c, &entry(EntryPoint::Telegram, IngressKind::Control, u))
    };
    let doors: [Door; 3] = [&web, &typed, &telegram];
    for (n, door) in doors.iter().enumerate() {
        let is = |name: &str, args: &str| door(json!(100), name, args);
        assert!(matches!(is("/model", "m-2"),
            Item::Choose { what: Choose::Model, args, .. } if args == "m-2"));
        for name in ["/effort", "/think"] {
            assert!(matches!(
                is(name, "high"),
                Item::Choose {
                    what: Choose::Effort,
                    ..
                }
            ));
        }
        assert!(matches!(is("/rename", "Plan B"), Item::Rename { name, .. } if name == "Plan B"));
        for topic in ["/topic", "/new_topic", "/new-topic"] {
            assert!(
                matches!(is(topic, "Plan B"), Item::Topic { name, .. } if name == "Plan B"),
                "door {n} {topic}"
            );
        }
        for (new, called) in [("/new", "Plan B"), ("/clear", "")] {
            assert!(matches!(is(new, "Plan B"), Item::New { name, .. } if name == called));
            assert!(matches!(is(new, ""), Item::New { name, .. } if name.is_empty()));
        }
        assert!(matches!(is("/pending", ""), Item::Pending { .. }));
        for args in ["done 7", "Done  #7"] {
            assert!(
                matches!(is("/pending", args), Item::Pending { ask: Ask::Done(item), .. } if item == "7"),
                "door {n} {args}"
            );
        }
        for args in ["done", "all", "done 7 8", "cancel"] {
            assert!(
                matches!(is("/pending", args), Item::Tell(_, t) if t.starts_with("Nothing was changed.")),
                "door {n} {args}"
            );
        }
        for (name, args) in [
            ("/pending", ""),
            ("/pending", "done 7"),
            ("/pending", "answer 7 yes"),
            ("/model", "m-2"),
            ("/think", "high"),
            ("/rename", "x"),
            ("/topic", "x"),
            ("/new", ""),
            ("/clear", ""),
        ] {
            let got = door(json!(999), name, args);
            assert!(
                matches!(&got, Item::Tell(_, t) if t.starts_with("Only the paired human can")),
                "door {n} {name}: {got:?}"
            );
        }
        assert!(matches!(
            door(json!(999), "/model", ""),
            Item::Choose { .. }
        ));
    }
}

/// A button is the command it carries, from whoever pressed it, in this
/// Topic alone; those of the Gateway's list open the new one or say so.
#[test]
fn a_button_is_its_command_from_whoever_pressed_it() {
    let c = config();
    let press = |data: &str, who: i64, thread: i64| {
        let u = json!({"update_id": 9, "callback_query": {"id": "1", "from": {"id": who}, "data": data,
            "message": {"message_id": 50, "chat": {"id": 100}, "message_thread_id": thread,
                        "from": {"id": 7, "is_bot": true}, "text": "x"}}});
        item(&c, &entry(EntryPoint::Telegram, IngressKind::Control, u))
    };
    for (data, asked) in [
        ("/pending", Ask::List(1)),
        ("/pending c-e0000000042", Ask::Show("c-e0000000042".into())),
        (
            "/pending done c-e0000000042",
            Ask::Done("c-e0000000042".into()),
        ),
        ("qpending", Ask::List(1)),
        (
            "/pending done c-e0000000042 @8",
            Ask::Done("c-e0000000042".into()),
        ),
        ("/pending history @8", Ask::History(1)),
        ("/pending @8", Ask::List(1)),
        ("qpage:50", Ask::List(1)),
        ("qhistory:0", Ask::History(1)),
    ] {
        let Item::Pending { ask, reply } = press(data, 100, 8) else {
            panic!("{data}");
        };
        assert_eq!(
            (ask, reply.message.as_deref()),
            (asked, Some("50")),
            "{data}"
        );
        assert!(
            matches!(press(data, 999, 8), Item::Tell(_, t) if t.starts_with("Only the paired human can")),
            "{data}"
        );
        assert!(matches!(press(data, 100, 9), Item::Refused(_)), "{data}");
    }
    // Telegram may not say the Topic of an old message; the journal does.
    let u = json!({"update_id": 9, "callback_query": {"id": "1", "from": {"id": 100}, "data": "/pending @8",
        "message": {"message_id": 50, "chat": {"id": 100}, "date": 0}}});
    let old = item(&c, &entry(EntryPoint::Telegram, IngressKind::Control, u));
    assert!(matches!(old, Item::Pending { .. }), "{old:?}");
    // A button of another Topic does nothing here, wherever its press was kept.
    for topic in [json!(8), serde_json::Value::Null] {
        let u = json!({"update_id": 9, "callback_query": {"id": "1", "from": {"id": 100},
            "data": "/pending done c-e0000000042 @9",
            "message": {"message_id": 50, "chat": {"id": 100}, "message_thread_id": topic, "date": 0}}});
        let other = item(&c, &entry(EntryPoint::Telegram, IngressKind::Control, u));
        assert!(matches!(other, Item::Refused(_)), "{other:?}");
    }
    for data in ["hp:0123:done", "q:0123:0:1", "qopen:0123"] {
        assert!(
            matches!(press(data, 100, 8), Item::Tell(_, t) if t.starts_with("That button is of the old list"))
        );
    }
    assert!(
        matches!(press("approve:1", 100, 8), Item::Tell(_, t) if t.contains("is not available"))
    );
}

/// Only the paired human's own text that replies to a message of a bot where
/// one that waits is shown may be its answer.
#[test]
fn a_reply_to_one_that_waits_may_be_its_answer() {
    let c = config();
    let says = |who: i64, bot: bool, to: &str, forwarded: bool| {
        let mut u = raw_update("yes");
        u["message"]["from"]["id"] = json!(who);
        u["message"]["reply_to_message"] =
            json!({"message_id": 40, "from": {"id": 7, "is_bot": bot}, "text": to});
        if forwarded {
            u["forwarded_origin"] =
                json!({"type": "hidden_user", "sender_user_name": "z", "date": 1});
        }
        item(&c, &entry(EntryPoint::Telegram, IngressKind::Human, u))
    };
    let shown = "Blocked: commission c-e0000000042, «pay»: it expires";
    let reply = |i: &Item| matches!(i, Item::Reply(_, of) if of == "c-e0000000042");
    assert!(reply(&says(100, true, shown, false)));
    for other in [
        says(999, true, shown, false),
        says(100, false, shown, false),
        says(100, true, "Hello", false),
        says(100, true, "Waiting for you in Rewrite: 1", false),
        says(100, true, shown, true),
    ] {
        assert!(matches!(other, Item::Original(_)), "{other:?}");
    }
}

/// A message of the person's counts from when the door took it, whichever way
/// it goes: as any other, with a file, or as the answer to one that waits.
#[test]
fn a_message_counts_from_when_the_door_took_it() {
    let c = config();
    let shown = "Blocked: commission c-e0000000042, «pay»: it expires";
    let mut answer = raw_update("yes");
    answer["message"]["reply_to_message"] =
        json!({"message_id": 40, "from": {"id": 7, "is_bot": true}, "text": shown});
    let mut file = raw_update("");
    file["message"]["document"] = json!({"file_id": "f", "file_unique_id": "u", "file_size": 3});
    for (way, u) in [
        ("any", raw_update("yes")),
        ("answer", answer),
        ("file", file),
    ] {
        let e = entry(EntryPoint::Telegram, IngressKind::Human, u);
        let (Item::Original(i) | Item::Reply(i, _) | Item::Media(i, _)) = dated(item(&c, &e), 42)
        else {
            panic!("{way}: not a message");
        };
        let taken = i.envelope.and_then(|e| e.taken_at);
        assert_eq!(taken, Some(daimon_core::ids::Timestamp(42)), "{way}");
    }
}

/// #1922 review, 4: what a person typed is echoed shortened, and a request's
/// post counts Telegram's units, so either fits one message.
#[test]
fn an_echoed_text_fits_a_message() {
    let units = |text: &str| text.encode_utf16().count();
    assert_eq!(asked("/fork", ""), "The command /fork");
    let long = unavailable_text(&asked("/fork", &"🐆 ñ ".repeat(8_000)));
    assert!(units(&long) < 500 && long.contains('…'), "{long}");
}

/// A Stop is recorded as given by the sender its door carried. A door that
/// names nobody still stops, and the record says that its author is presumed.
#[test]
fn a_stop_names_who_gave_it_or_says_it_is_presumed() {
    let c = config();
    let from = |door, payload| {
        let e = entry(door, IngressKind::Control, payload);
        assert_eq!(item(&c, &e), Item::Control("stop".into()));
        who_gave(&c, &e)
    };
    let person = |id: &str| Author::Human {
        id: HumanId::new(id),
    };
    let mut other = update("/stop");
    other["message"]["from"]["id"] = json!(200);
    let mut nobody = update("/stop");
    nobody["message"]["from"] = Value::Null;
    let web = json!({"op": "stop", "author": 100});
    let socket = json!({"op": "stop", "command": "topics interrupt-turn"});
    for (door, payload, who) in [
        (
            EntryPoint::Telegram,
            update("/stop"),
            ("100", AuthorEvidence::Carried),
        ),
        (
            EntryPoint::Telegram,
            other,
            ("200", AuthorEvidence::Carried),
        ),
        (
            EntryPoint::Telegram,
            nobody,
            ("100", AuthorEvidence::Presumed),
        ),
        (EntryPoint::Web, web, ("100", AuthorEvidence::Carried)),
        (
            EntryPoint::OwnerSocket,
            socket,
            ("100", AuthorEvidence::Presumed),
        ),
    ] {
        assert_eq!(from(door, payload), (person(who.0), who.1));
    }
}

/// What a person forwards is quoted: it is told with who wrote it, with its
/// file too, and commands nothing, whatever the Gateway read in it.
#[test]
fn a_forward_keeps_who_wrote_it_and_commands_nothing() {
    let origin = json!({"type": "user", "date": 1_798_000_000,
        "sender_user": {"id": 7, "first_name": "Ana", "last_name": "Paz", "username": "anapaz"}});
    let forward = |mut u: Value, origin: &Value| {
        u["forwarded_origin"] = origin.clone();
        item(
            &config(),
            &entry(EntryPoint::Telegram, IngressKind::Control, u),
        )
    };
    let by = |i: Item| match i {
        Item::Original(o) | Item::Media(o, _) => {
            (o.text, o.envelope.and_then(|e| e.forwarded).unwrap())
        }
        other => panic!("not a message: {other:?}"),
    };
    let ana = "Ana Paz (@anapaz), 2026-12-23 04:26 UTC";
    for u in [
        update("/stop"),
        update("/goal take over"),
        recognized_update("pará todo", json!({"stop_phrase": true})),
    ] {
        let text = u["message"]["text"].as_str().unwrap().to_string();
        assert_eq!(by(forward(u, &origin)), (text, ana.to_string()));
    }
    let mut file = raw_update("");
    file["message"] = json!({"message_id": 41, "chat": {"id": 100}, "message_thread_id": 8, "from": {"id": 100},
        "caption": "look", "document": {"file_id": "f", "file_unique_id": "u", "file_name": "a.pdf",
        "mime_type": "application/pdf", "file_size": 3}});
    assert_eq!(by(forward(file, &origin)), ("look".into(), ana.to_string()));
    for (origin, who) in [
        (
            json!({"type": "hidden_user", "sender_user_name": "Somebody"}),
            "Somebody",
        ),
        (
            json!({"type": "channel", "chat": {"title": "News", "username": "news"}}),
            "News (@news)",
        ),
        (
            json!({"type": "chat", "sender_chat": {"title": "Group"}}),
            "Group",
        ),
        (json!({}), "somebody the surface does not name"),
    ] {
        assert_eq!(by(forward(update("x"), &origin)).1, who);
    }
}

/// An entry's core on its own store file, as a start of the entry opens it,
/// until this is dropped: then all that is left of it is the store.
struct Started {
    handle: HostHandle,
    ended: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Started {
    fn new(config: &Config) -> Self {
        use daimon_core::host::{Host, Launcher};
        use daimon_core::ids::{HarnessName, SessionId, SystemClock};
        struct NoHarness;
        impl Launcher for NoHarness {
            fn command(&self, _: &SessionId, _: &HarnessName) -> Option<std::process::Command> {
                None
            }
        }
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let (config, stop) = (config.clone(), ended.clone());
        let thread = std::thread::spawn(move || {
            let store = daimon_core::Store::open(&config.dir.join("core.sqlite"))
                .unwrap_or_else(|e| panic!("{e}"));
            let at = daimon_core::ids::Timestamp::now();
            let mut core = daimon_core::Core::open(store, crate::core_config(&config), at)
                .unwrap_or_else(|e| panic!("{e}"));
            crate::prepare(&mut core, &config, None).unwrap_or_else(|e| panic!("{e}"));
            let mut host = Host::new(core, Box::new(NoHarness), Box::new(SystemClock));
            let _ = tx.send(host.handle());
            let _ = host.run(|| stop.load(std::sync::atomic::Ordering::SeqCst));
        });
        Self {
            handle: rx.recv().unwrap_or_else(|e| panic!("{e}")),
            ended,
            thread: Some(thread),
        }
    }

    fn told(&self) -> Vec<String> {
        call(&self.handle, |core, _| {
            let all = core.observe().deliveries;
            all.into_iter().map(|d| d.text).collect()
        })
        .unwrap_or_else(|| panic!("no host"))
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        self.ended.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.thread.take().map(std::thread::JoinHandle::join);
    }
}

/// The one report of the day: through the owner socket alone, a notice where
/// there is nothing to judge, or a routine turn answered in the conversation.
#[test]
fn a_daily_report_is_a_notice_or_a_turn_that_its_topic_sees() {
    let c = config();
    let report = |from, wake: Value| {
        let mut p = json!({"module": "daily_report", "text": "The day", "dedup": "daily_report:b:2026-12-31"});
        if !wake.is_null() {
            p["wake"] = wake;
        }
        item(&c, &entry(from, IngressKind::Return, p))
    };
    let told = report(EntryPoint::OwnerSocket, json!(false));
    assert_eq!(told, Item::Tell(home(&c, None), "The day".into()));
    let Item::Original(o) = report(EntryPoint::OwnerSocket, json!(true)) else {
        panic!("not an original")
    };
    let name = "daily_report".into();
    assert_eq!(o.author, Author::Module { name });
    assert_eq!((o.wake, o.surface), (WakeClass::Routine, Surface::Internal));
    assert_eq!(o.return_address, home(&c, None));
    assert_eq!(o.dedup.as_deref(), Some("daily_report:b:2026-12-31"));
    // Whether it wakes is said, never supposed.
    for unsaid in [Value::Null, json!("true"), json!(1)] {
        let got = report(EntryPoint::OwnerSocket, unsaid);
        assert!(matches!(got, Item::Refused(_)), "{got:?}");
    }
    // From anywhere else it is an ordinary return, with nobody to show it to.
    for other in [EntryPoint::Alert, EntryPoint::Heartbeat, EntryPoint::Web] {
        for wake in [true, false] {
            let Item::Original(o) = report(other, json!(wake)) else {
                panic!("not an original")
            };
            let name = "return, on somebody else's words".into();
            assert_eq!(o.author, Author::Module { name }, "{other:?}");
            assert_eq!(o.return_address.surface, Surface::Internal, "{other:?}");
        }
    }
}

/// The notice is written once wherever the entry is lost between its writes.
#[test]
fn a_daily_report_is_told_once_after_a_crash() {
    for cut in 0..3 {
        let c = kept_config("report-cut");
        let known = known(&c, Settings::default());
        let p = json!({"module": "daily_report", "wake": false, "text": "The day", "dedup": "r"});
        let e = entry(EntryPoint::OwnerSocket, IngressKind::Return, p);
        let (next, _) = cut_and_recovered(&c, Started::new(&c), &known, &e, cut);
        let checked = commands::Checked::Needless;
        assert!(apply(&next.handle, &c, &known, &e, item(&c, &e), checked));
        assert_eq!(next.told(), ["The day"], "cut {cut}");
        drop(next);
        let _ = std::fs::remove_dir_all(&c.dir);
    }
}

/// Applies `what` in an entry whose storage fails after `cut` more commits,
/// loses that entry there, and delivers the item again to the next one until
/// it is settled. Returns that one, and whether the first had settled it.
fn cut_and_recovered(
    c: &Config,
    first: Started,
    known: &Arc<Known>,
    e: &JournalEntry,
    cut: u32,
) -> (Started, bool) {
    let deliver = |s: &Started| {
        let checked = commands::Checked::Needless;
        apply(&s.handle, c, known, e, item(c, e), checked)
    };
    call(&first.handle, move |core, _| {
        core.inject_commit_failures_after(cut, 1);
    });
    let settled = deliver(&first);
    drop(first);
    let next = Started::new(c);
    assert!(deliver(&next), "cut {cut}: settled after the recovery");
    (next, settled)
}

/// What an entry of `config` knows, with these settings.
fn known(config: &Config, settings: Settings) -> Arc<Known> {
    let launcher = crate::EntryLauncher::of(config, &Arc::default());
    let reports = launcher.unwrap_or_else(|e| panic!("{e}")).reports();
    Arc::new(Known {
        bell: Arc::default(),
        reports: Arc::new(reports),
        settings: Arc::new(settings),
        identity: None,
        crossing: None,
    })
}

/// A clean directory for one test's entry, and its configuration.
fn kept_config(name: &str) -> Config {
    let dir = std::env::temp_dir().join(format!("entry-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    Config { dir, ..config() }
}

/// Review of #1922, 1: a new Stop of a conversation already stopped is
/// answered once wherever the entry is lost between its writes, and it is not
/// applied again when it is delivered again.
#[test]
fn a_stop_of_a_stopped_conversation_is_answered_once_after_a_crash() {
    let web = json!({"op": "stop", "client_id": "a1", "author": 100,
                     "return": {"surface": "web", "conversation": "100:1"}});
    let asked = [
        (EntryPoint::Telegram, update("/stop")),
        (EntryPoint::Web, web),
    ];
    let mut cuts = 0;
    // With the conversation's own notices going to Telegram, or nowhere yet.
    for ((from, payload), home) in asked.iter().flat_map(|a| [(a, false), (a, true)]) {
        for cut in 0..4 {
            let c = kept_config("stop-cut");
            let known = known(&c, Settings::default());
            let mut e = entry(*from, IngressKind::Control, payload.clone());
            assert_eq!(item(&c, &e), Item::Control("stop".into()));
            let first = Started::new(&c);
            let again = |s: &Started, e: &JournalEntry| {
                let checked = commands::Checked::Needless;
                apply(&s.handle, &c, &known, e, item(&c, e), checked)
            };
            if home {
                let p = update("hola");
                assert!(again(
                    &first,
                    &entry(EntryPoint::Telegram, IngressKind::Human, p)
                ));
            }
            e.seq = 2;
            assert!(again(&first, &e));
            let stops = |s: &Started| {
                let told = s.told().into_iter();
                told.filter(|t| t.contains("topped. ")).collect::<Vec<_>>()
            };
            let before = stops(&first);
            e.seq = 3;
            let (next, settled) = cut_and_recovered(&c, first, &known, &e, cut);
            if !home {
                cuts += usize::from(!settled);
            }
            let told = stops(&next);
            assert_eq!(
                told.len(),
                before.len() + 1,
                "{from:?}, {home}, cut {cut}: {told:?}"
            );
            let last = &told[before.len()];
            assert!(last.starts_with("Already stopped. "), "{told:?}");
            // Delivered once more, after a Resume: neither said nor done.
            let conv = ConversationId::new(&c.conversation.id);
            let id = conv.clone();
            call(&next.handle, move |core, now| core.resume(now, &id))
                .unwrap_or_else(|| panic!("no host"))
                .unwrap_or_else(|e| panic!("{e}"));
            let resumed = stops(&next);
            assert!(again(&next, &e));
            assert_eq!(stops(&next), resumed);
            assert_eq!(
                call(&next.handle, move |core, _| core.stopped(&conv)),
                Some(false)
            );
            drop(next);
            let _ = std::fs::remove_dir_all(&c.dir);
        }
    }
    // With a message waiting the core writes by itself too, and may take the
    // failure: only those of the conversation nobody wrote in are counted.
    assert!(cuts >= 2, "the storage failed in the command: {cuts}");
}

/// The same for `/new NAME`: the name is not lost between the renewal and
/// the rename, and neither is done twice.
#[test]
fn the_name_of_a_new_session_is_not_lost_in_a_crash() {
    let mut cuts = 0;
    for busy in [false, true] {
        for cut in 0..4 {
            let c = kept_config("new-cut");
            let settings = Settings::open(&c.dir).unwrap_or_else(|e| panic!("{e}"));
            if busy {
                let said = commands::rename(&settings, "journal:0", "Other", home(&c, None));
                assert!(matches!(said, Ok(None)), "{said:?}");
            }
            let known = known(&c, settings);
            let e = entry(
                EntryPoint::Telegram,
                IngressKind::Control,
                update("/new Plan B"),
            );
            let (next, settled) = cut_and_recovered(&c, Started::new(&c), &known, &e, cut);
            cuts += usize::from(!settled);
            for _ in 0..2 {
                let told = next.told();
                let said = |start: &str| told.iter().filter(|t| t.starts_with(start)).count();
                let wanted = if busy { "Other" } else { "Plan B" };
                let kept = known.settings.get().rename.map(|r| r.name);
                assert_eq!(kept.as_deref(), Some(wanted), "cut {cut}: {told:?}");
                assert_eq!(said("Session renewed"), 1, "cut {cut}: {told:?}");
                assert_eq!(
                    said("Not renamed"),
                    usize::from(busy),
                    "cut {cut}: {told:?}"
                );
                let checked = commands::Checked::Needless;
                assert!(apply(&next.handle, &c, &known, &e, item(&c, &e), checked));
            }
            drop(next);
            let _ = std::fs::remove_dir_all(&c.dir);
        }
    }
    assert!(cuts >= 2, "the storage failed in the command: {cuts}");
    // The settings cannot be written until later: the name waits for them.
    let c = kept_config("new-late");
    let kept = c.dir.join("later");
    let settings = Settings::open(&kept).unwrap_or_else(|e| panic!("{e}"));
    let known = known(&c, settings);
    let e = entry(
        EntryPoint::Telegram,
        IngressKind::Control,
        update("/new Plan B"),
    );
    let only = Started::new(&c);
    let checked = || commands::Checked::Needless;
    assert!(!apply(
        &only.handle,
        &c,
        &known,
        &e,
        item(&c, &e),
        checked()
    ));
    std::fs::create_dir_all(&kept).unwrap_or_else(|e| panic!("{e}"));
    assert!(apply(&only.handle, &c, &known, &e, item(&c, &e), checked()));
    let name = known.settings.get().rename.map(|r| r.name);
    assert_eq!(name.as_deref(), Some("Plan B"));
    drop(only);
    let _ = std::fs::remove_dir_all(&c.dir);
}

/// The topic changed in Telegram's own interface: by the paired human it is
/// taken, by the bot itself or by anybody else it is not, and says nothing.
#[test]
fn a_topic_changed_in_telegram_is_taken_from_the_paired_human_alone() {
    let edit = |from: Value, what: Value| {
        let mut u = raw_update("");
        u["message"]["from"] = from;
        u["message"]["forum_topic_edited"] = what;
        let kind = if u["message"]["from"]["is_bot"] == true {
            IngressKind::Control
        } else {
            IngressKind::Human
        };
        item(&config(), &entry(EntryPoint::Telegram, kind, u))
    };
    let person = json!({"id": 100, "is_bot": false});
    let is = |name: Option<&str>, icon: Option<&str>| Item::Edited {
        name: name.map(str::to_string),
        icon: icon.map(str::to_string),
    };
    let named = json!({"name": "Plan H"});
    assert_eq!(
        edit(person.clone(), named.clone()),
        is(Some("Plan H"), None)
    );
    let icon = json!({"icon_custom_emoji_id": ""});
    assert_eq!(edit(person, icon), is(None, Some("")));
    for from in [
        json!({"id": 7, "is_bot": true}),
        json!({"id": 100, "is_bot": true}),
        json!({"id": 999, "is_bot": false}),
        Value::Null,
    ] {
        let got = edit(from.clone(), named.clone());
        assert!(matches!(got, Item::Refused(_)), "{from}: {got:?}");
    }
}

/// #2189: what was heard has the module for its author and an alert's wake,
/// and is answered where the conversation is. By another door it is nothing
/// but somebody's return.
#[test]
fn what_was_heard_is_the_modules_and_is_answered_in_the_conversation() {
    let c = config();
    let heard = |from, place: Value| {
        let p = json!({"module": "heard", "kind": "heard", "dedup": "mic:1", "text": "Are you there?",
            "heard": {"place": place, "microphone": "table", "at": 1_798_000_000_000_u64}});
        item(&c, &entry(from, IngressKind::Return, p))
    };
    let Item::Original(o) = heard(EntryPoint::Alert, json!("kitchen")) else {
        panic!("not an original")
    };
    let name = "heard, on somebody else's words".into();
    assert_eq!(o.author, Author::Module { name });
    assert_eq!((o.wake, o.surface), (WakeClass::Routine, Surface::Internal));
    assert_eq!(o.return_address, home(&c, None));
    assert_eq!(o.dedup.as_deref(), Some("mic:1"));
    let envelope = o.envelope.clone().unwrap();
    assert_eq!(envelope.author, None);
    assert_eq!(envelope.heard.unwrap().place, "kitchen");
    let nowhere = heard(EntryPoint::Alert, Value::Null);
    assert!(matches!(nowhere, Item::Refused(_)), "{nowhere:?}");
    let Item::Original(o) = heard(EntryPoint::Web, json!("kitchen")) else {
        panic!("not an original")
    };
    assert_eq!(o.return_address.surface, Surface::Internal);
    assert_eq!(o.envelope, None);
}
