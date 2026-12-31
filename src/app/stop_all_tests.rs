//! Who may stop everything, how long an order lasts, and what is written.
use super::*;
use crate::engine_flag::{EngineFlag, EngineFlagConfig};
use daimon_engine_flag::{ConversationKey, Engine, FlagStore};
use serde_json::{Value, json};
use tempfile::{NamedTempFile, TempDir};

/// What the serving release of a folder says of all of them.
fn releases(at: &std::path::Path, says: &str) -> PathBuf {
    let scripts = at.join("releases/core-now/scripts/topic");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(scripts.join("daimon-release"), format!("print('{says}')")).unwrap();
    std::os::unix::fs::symlink("core-now", at.join("releases/current")).unwrap();
    at.join("releases")
}

fn app(global_stop: bool) -> (App, NamedTempFile, TempDir, FlagStore) {
    app_where(global_stop.then_some(
        r#"{"read": ["core-now"], "do_not_read": [], "not_known": [], "cannot_serve": {}}"#,
    ))
}

fn app_where(says: Option<&str>) -> (App, NamedTempFile, TempDir, FlagStore) {
    let (mut app, db) = super::super::tests::sample_app();
    let dir = tempfile::tempdir().unwrap();
    let global_stop = says.map(|says| releases(dir.path(), says));
    let path = dir.path().join("flag.sqlite");
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.config.telegram.human_request_language = crate::config::HumanRequestLanguage::En;
    shared.config.interaction = Some(
        serde_json::from_value(json!({"human_id": 100, "chat_id": 100, "topic_id": 1})).unwrap(),
    );
    shared.engine_flag = Arc::new(
        EngineFlag::open(Some(&EngineFlagConfig {
            store: path.clone(),
            topics: vec!["*".into()],
            cross_engine: false,
            doors: Default::default(),
            old_engine_off: true,
            global_stop,
            goes_on: Default::default(),
            new_topic_door: None,
        }))
        .unwrap(),
    );
    let mut flag = FlagStore::open(&path).unwrap();
    flag.assign(&ConversationKey::topic(100, 8), Engine::New, 1)
        .unwrap();
    (app, db, dir, flag)
}

/// What Telegram gave, changed by `with`.
fn message(id: i64, text: &str, with: Value) -> Update {
    let sent = crate::engine_flag::now() / 1000;
    let mut raw = json!({"update_id": id, "message": {
        "message_id": id, "message_thread_id": 7, "date": sent, "text": text,
        "chat": {"id": 100, "type": "private"},
        "from": {"id": 100, "is_bot": false, "first_name": "Person"},
    }});
    let Value::Object(with) = with else {
        panic!("fields")
    };
    raw["message"].as_object_mut().unwrap().extend(with);
    Update::from_poll(raw).unwrap()
}

fn said(app: &App, update: &Update) -> String {
    let text = telegram_ingress::typed_text(update).unwrap();
    let (name, args) = normalize_command(text, None).unwrap();
    let asked = exact(text, None).then(|| read(&name, &args).unwrap());
    reply(app, update, proven(app, update), asked).unwrap()
}

#[test]
fn only_these_words_ask_for_it() {
    let asked = |text: &str| {
        let (name, args) = normalize_command(text, Some("a_bot")).unwrap();
        read(&name, &args)
    };
    assert_eq!(asked("/stop all"), Some(Asked::Order));
    assert_eq!(asked("/stop   ALL "), Some(Asked::Order));
    assert_eq!(asked("/stop@a_bot all"), Some(Asked::Order));
    assert_eq!(asked("/stop all status"), Some(Asked::Status));
    assert_eq!(asked("/resume all"), Some(Asked::End));
    for other in [
        "/stop",
        "/resume",
        "/stop all now",
        "/stop everything",
        "/goal all",
    ] {
        assert_eq!(asked(other), None, "{other}");
    }
}

#[test]
fn the_person_pauses_everything_for_a_time_and_ends_it() {
    let (app, _db, _dir, flag) = app(true);
    let order = message(1, "/stop all", json!({}));
    let text = said(&app, &order);
    assert!(
        text.contains(&host()) && text.contains("other hosts"),
        "{text}"
    );
    assert!(text.contains("/stop in that Topic"), "{text}");
    let row = flag.pause().unwrap().unwrap();
    assert_eq!((row.id.as_str(), row.person.as_str()), ("tg:1", "100"));
    let sent = u64::try_from(order.message.as_ref().unwrap().date.unwrap()).unwrap() * 1000;
    assert_eq!(row.until, sent + WINDOW_MS);
    // The same message read again is the same order.
    said(&app, &order);
    assert_eq!(flag.pause().unwrap(), Some(row.clone()));
    let status = said(&app, &message(2, "/stop all status", json!({})));
    assert!(
        status.contains("0 stopped") && status.contains("no process"),
        "{status}"
    );
    said(&app, &message(3, "/resume all", json!({})));
    let ended = flag.pause().unwrap().unwrap();
    assert!(ended.id == row.id && !ended.holds(row.at + 1), "{ended:?}");
    // Read once more after it ended, it does not begin again.
    said(&app, &order);
    assert_eq!(flag.pause().unwrap(), Some(ended));
    let none = said(&app, &message(4, "/resume all", json!({})));
    assert!(none.contains("not paused"), "{none}");
}

#[test]
fn nobody_else_orders_or_ends_it() {
    let (app, _db, _dir, flag) = app(true);
    let forward = json!({"type": "user", "date": 1,
        "sender_user": {"id": 100, "is_bot": false, "first_name": "Person"}});
    let others = [
        json!({"from": {"id": 101, "is_bot": false, "first_name": "Other"}}),
        json!({"from": {"id": 100, "is_bot": true, "first_name": "Bot"}}),
        json!({"sender_business_bot": {"id": 7, "is_bot": true, "first_name": "Bot"}}),
        json!({"is_from_offline": true}),
        json!({"via_bot": {"id": 7, "is_bot": true, "first_name": "Bot"}}),
    ];
    // What is forwarded is quoted: it asks for nothing.
    let quoted = message(40, "/stop all", json!({"forward_origin": forward}));
    assert_eq!(telegram_ingress::typed_text(&quoted), None);
    for (n, with) in others.iter().enumerate() {
        let refused = said(&app, &message(n as i64, "/stop all", with.clone()));
        assert!(
            refused.starts_with("Only this daimon's own person"),
            "{with}: {refused}"
        );
    }
    // One that no poll brought: written into the journal by something here.
    let mut made = message(50, "/stop all", json!({}));
    made.direct_human_text = false;
    assert!(said(&app, &made).starts_with("Only"));
    assert_eq!(flag.pause().unwrap(), None);
    said(&app, &message(60, "/stop all", json!({})));
    let held = flag.pause().unwrap();
    for with in others {
        said(&app, &message(70, "/resume all", with));
    }
    assert_eq!(flag.pause().unwrap(), held);
}

#[test]
fn a_late_order_or_one_that_is_switched_off_stops_nothing_and_says_so() {
    let (on, _db, _dir, flag) = app(true);
    let old = crate::engine_flag::now() / 1000 - WINDOW_MS / 1000;
    let late = said(&on, &message(1, "/stop all", json!({"date": old})));
    assert!(late.contains("late"), "{late}");
    // What is left of it counts, and never more than its whole time.
    said(&on, &message(2, "/stop all", json!({"date": old + 60})));
    let left = flag.pause().unwrap().unwrap();
    // It counts from when the person sent it: what they wrote after that is
    // answered, also what an entry took before this was read.
    assert_eq!(
        (left.at, left.until),
        ((old + 60) * 1000, (old + 60) * 1000 + WINDOW_MS)
    );
    // Its answers are waited for from now.
    assert!(left.since > left.at + ANSWERS_MS);
    said(&on, &message(3, "/stop all", json!({"date": old * 2})));
    let ahead = flag.pause().unwrap().unwrap();
    assert!(ahead.id == "tg:3" && ahead.until - ahead.since <= WINDOW_MS);
    let (off, _db, _dir, flag) = app(false);
    let text = said(&off, &message(4, "/stop all", json!({})));
    assert!(
        text.contains("switched off") && text.contains("nor was this Topic"),
        "{text}"
    );
    assert_eq!(flag.pause().unwrap(), None);
}

/// Another number of slashes, another bot's name, or one while this bot's own
/// is not known: it may not be for this one.
#[test]
fn only_an_order_written_exactly_to_this_bot_counts() {
    for (text, bot, is) in [
        ("/stop all", None, true),
        ("  /stop all", None, true),
        ("/Resume all", Some("a_bot"), true),
        ("/stop@A_Bot all", Some("a_bot"), true),
        ("//stop all", Some("a_bot"), false),
        ("///resume all", None, false),
        ("/stop@a_bot all", None, false),
        ("/stop@a_bot all", Some(""), false),
        ("/stop@b_bot all", Some("a_bot"), false),
        ("/stop@ all", Some("a_bot"), false),
        ("/stop@a_bot@a_bot all", Some("a_bot"), false),
    ] {
        assert_eq!(exact(text, bot), is, "{text} to {bot:?}");
    }
    let (app, _db, _dir, flag) = app(true);
    for (n, text) in ["//stop all", "/stop@some_bot all"].iter().enumerate() {
        let told = said(&app, &message(n as i64, text, json!({})));
        assert!(told.starts_with("Nothing was changed"), "{text}: {told}");
    }
    assert_eq!(flag.pause().unwrap(), None);
    said(&app, &message(3, "/stop all", json!({})));
    said(&app, &message(4, "//resume all", json!({})));
    let now = crate::engine_flag::now();
    assert!(flag.pause().unwrap().unwrap().holds(now));
}

/// Where others read, they learn nothing of this person's topics: neither at
/// once, nor when asked how it stands, nor from what is told later.
#[tokio::test]
async fn what_names_topics_goes_only_to_the_private_chat() {
    let (mut app, _db, _dir, mut flag) = app(true);
    let (url, calls) = super::super::engine_flag_admission_tests::telegram_stub().await;
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.telegram = crate::telegram::TelegramClient::new("t".into(), url);
    let key = ConversationKey::topic(100, 8);
    flag.register_conversation(&key, "Garden", 1).unwrap();
    let heard = || -> Vec<(i64, i64, String)> {
        std::mem::take(&mut *calls.lock().unwrap())
            .iter()
            .filter_map(|call| call.strip_prefix("sendMessage "))
            .map(|body| serde_json::from_str::<Value>(body).unwrap())
            .map(|m| {
                let at = |field: &str| m[field].as_i64().unwrap_or_default();
                let text = m["text"].as_str().unwrap().to_string();
                (at("chat_id"), at("message_thread_id"), text)
            })
            .collect()
    };
    let group = json!({"chat": {"id": -500, "type": "supergroup"}, "message_thread_id": 9});
    let all = [
        ("/stop all", "I am stopping"),
        ("/stop all status", "Paused until"),
        ("/resume all", "go on"),
    ];
    for (n, (text, says)) in all.iter().enumerate() {
        assert!(take(&app, &message(n as i64 + 1, text, group.clone())).await);
        if n == 0 {
            watch(&app).await;
        }
        let heard = heard();
        let (there, private): (Vec<_>, Vec<_>) = heard.into_iter().partition(|m| m.0 == -500);
        assert_eq!(there.len(), 1, "{text}: {there:?}");
        assert_eq!(there[0].2, "I answered you in our private chat.");
        assert!(
            private.iter().all(|m| (m.0, m.1) == (100, 1)),
            "{private:?}"
        );
        assert!(private[0].2.contains(says), "{text}: {private:?}");
        let named = private.iter().any(|m| m.2.contains("#Garden"));
        assert_eq!(named, n < 2, "{text}: {private:?}");
    }
    // In the private chat it is answered in the topic where it was written; an
    // earlier one, read after it from another, does not move what follows.
    let sent = crate::engine_flag::now() / 1000;
    let last = json!({"date": sent});
    take(&app, &message(9, "/stop all", last)).await;
    let earlier = json!({"date": sent, "message_thread_id": 5});
    said(&app, &message(8, "/stop all", earlier));
    watch(&app).await;
    let heard = heard();
    assert_eq!(heard.len(), 2);
    assert!(heard.iter().all(|m| (m.0, m.1) == (100, 7)), "{heard:?}");
}

/// Each topic hands over its own messages, and one that is being made holds
/// them: what the person wrote last counts, and they are told what was done.
#[test]
fn what_the_person_wrote_last_counts_whatever_comes_first() {
    let (app, _db, _dir, flag) = app(true);
    let now = || crate::engine_flag::now();
    let sent = |ago: u64| json!({"date": now() / 1000 - ago});
    said(&app, &message(1, "/stop all", sent(60)));
    said(&app, &message(3, "/stop all", sent(20)));
    let late = said(&app, &message(2, "/resume all", sent(40)));
    assert!(
        late.contains("it changed nothing") && late.contains("Paused until"),
        "{late}"
    );
    let row = flag.pause().unwrap().unwrap();
    assert!(row.id == "tg:3" && row.holds(now()));
    // However many from before it come, it is known as this Gateway's own.
    for n in 0..9 {
        said(&app, &message(100 + n, "/stop all", sent(30)));
    }
    let own = kept(&app.shared).unwrap().own;
    assert!(own.len() == 8 && own.iter().any(|(id, _)| id == "tg:3"));
    // An end that finds nothing to end is kept as well.
    said(&app, &message(4, "/resume all", sent(15)));
    let none = said(&app, &message(6, "/resume all", sent(5)));
    assert!(none.starts_with("Everything is not paused"), "{none}");
    let late = said(&app, &message(5, "/stop all", sent(10)));
    assert!(
        late.contains("it changed nothing") && late.contains("not paused"),
        "{late}"
    );
    assert!(!flag.pause().unwrap().unwrap().holds(now()));
    // Read again, they say what is so and not that they stop anything: the
    // last one, and one whose pause another replaced.
    for (n, ago) in [(3, 20), (1, 60)] {
        let again = said(&app, &message(n, "/stop all", sent(ago)));
        assert!(!again.contains("I am stopping"), "{again}");
        assert!(again.contains("not paused"), "{again}");
    }
}

/// The outcome is told once; a row that this Gateway did not write is told
/// to the person as such, also once.
#[tokio::test]
async fn a_row_from_elsewhere_is_told_to_the_person() {
    let (app, _db, _dir, mut flag) = app(true);
    said(&app, &message(1, "/stop all", json!({})));
    let told = |app: &App| kept(&app.shared).unwrap().told;
    // Nothing serves its one Topic: there is no answer to wait for. Nobody
    // hears it here, and a lost receipt is not sent again.
    watch(&app).await;
    assert_eq!(told(&app).as_deref(), Some("tg:1"));
    let at = crate::engine_flag::now();
    let foreign = PauseAsk::Stand("100".into(), at + 60_000);
    flag.decide_pause((at + 1_000, 9), &foreign, at).unwrap();
    watch(&app).await;
    assert_eq!(told(&app).as_deref(), Some("tg:9"));
    let own = kept(&app.shared).unwrap().own;
    assert!(own.iter().all(|(id, _)| id == "tg:1"));
}

/// Once the row is written, no answer says that nothing was changed.
#[test]
fn an_order_that_stands_says_so_though_nothing_could_be_counted() {
    let (app, _db, dir, flag) = app(true);
    let db = rusqlite::Connection::open(dir.path().join("flag.sqlite")).unwrap();
    db.execute_batch("DROP TABLE pause_receipts").unwrap();
    let text = said(&app, &message(1, "/stop all", json!({})));
    assert!(flag.pause().unwrap().is_some());
    assert!(
        text.starts_with("I am stopping the Topics (how many could not be counted)")
            && !text.contains("nothing was changed"),
        "{text}"
    );
}

/// It is configured, and one that could serve would go on: it stays off, the
/// Gateway serves, and the person reads which one.
#[test]
fn it_stays_off_while_a_release_that_could_serve_does_not_read_it() {
    for (says, words) in [
        (
            r#"{"read": ["core-now"], "do_not_read": ["core-old"], "not_known": [], "cannot_serve": {}}"#,
            "do not understand this order: core-old.",
        ),
        (
            r#"{"read": ["core-now"], "do_not_read": [], "not_known": ["core-mute"], "cannot_serve": {}}"#,
            "it is not known whether they understand it: core-mute.",
        ),
        ("usage", "I could not find out whether every release"),
    ] {
        let (app, _db, _dir, flag) = app_where(Some(says));
        let text = said(&app, &message(1, "/stop all", json!({})));
        assert!(
            text.contains("switched off") && text.contains(words),
            "{text}"
        );
        assert_eq!(flag.pause().unwrap(), None);
    }
}

/// What the app reads to offer it or not: how it is, not how it is configured.
#[tokio::test]
async fn the_owner_socket_says_whether_it_is_on() {
    let serves =
        r#"{"read": ["core-now"], "do_not_read": [], "not_known": [], "cannot_serve": {}}"#;
    let kept = r#"{"read": ["core-now"], "do_not_read": ["core-old"], "not_known": [], "cannot_serve": {}}"#;
    for (says, on) in [(Some(serves), true), (None, false), (Some(kept), false)] {
        let (mut app, _db, _dir, _flag) = app_where(says);
        // Where the owner socket answers for Stop at all.
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        shared.config.codex.shared_app_server = true;
        let status = stopping::command(&app, 100, "status", None).await.unwrap();
        assert_eq!(status, json!({"state": "no_operation", "global_stop": on}));
    }
}

/// One of an earlier release is told as not reached, with that release; one
/// that reads the order and is silent, or of which that is not known, is not.
#[test]
fn one_whose_release_does_not_read_it_is_told_as_not_reached() {
    let (mut app, _db, _dir, _flag) = app(true);
    let silent = |name: &str, process: Option<u32>| PauseAnswer {
        conversation: ConversationKey::topic(100, 8),
        name: name.into(),
        said: None,
        served: true,
        process,
    };
    let all = [
        silent("Old", Some(1)),
        silent("Quiet", Some(2)),
        silent("Mute", Some(3)),
        silent("Nameless", None),
    ];
    let runs = |process| match process {
        Some(1) => Runs::Unread("core-old".into()),
        Some(2) => Runs::Reads,
        Some(_) => Runs::Unknown(Some("core-mute".into())),
        None => Runs::Unknown(None),
    };
    let silent = Silent::by(&all, runs);
    let text = told_with(&app.shared, &all, &silent);
    for line in [
        "0 stopped on ",
        "\nThey do not answer: #Quiet.\n",
        "\nThey do not answer, and it is not known whether their release understands the order: #Mute (core-mute), #Nameless.\n",
        "because their release does not understand it: #Old (core-old).",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.config.telegram.human_request_language = crate::config::HumanRequestLanguage::Es;
    let text = told_with(&app.shared, &all, &silent);
    assert!(
        text.contains("No les llegó la orden y siguen trabajando")
            && text.contains("\nNo contestan: #Quiet.\n"),
        "{text}"
    );
}

/// A subagent from before goes on beside the answer: the person is told, and how
/// to end it.
#[test]
fn what_goes_on_beside_an_answer_is_said() {
    let (mut app, _db, _dir, _flag) = app(true);
    let answers = |detail: &str| PauseAnswer {
        conversation: ConversationKey::topic(100, 8),
        name: "Topic".into(),
        said: Some((PauseState::Answering, detail.into())),
        served: true,
        process: None,
    };
    let text = told(&app.shared, &[answers("review the docs")], false);
    assert!(
        text.contains("They answer you: #Topic.")
            && text.contains("#Topic (review the docs)")
            && text.contains("/stop in that Topic"),
        "{text}"
    );
    // What a project of the Topic left, beside that or alone, and what is not
    // known of it: the line claims no work where there may be none.
    let details = [
        "project alpha: make",
        "review the docs, project alpha: make",
        "project beta: not known whether its harness runs something by itself",
    ];
    let whole = |app: &App, heading: &str| {
        for detail in details {
            let text = told(&app.shared, &[answers(detail)], false);
            let line = format!("{heading}: #Topic ({detail}).");
            assert!(text.lines().any(|l| l == line), "{text}");
        }
        let text = told(&app.shared, &[answers("")], false);
        assert!(!text.contains(heading), "{text}");
    };
    whole(
        &app,
        "Background work, and what could not be confirmed (/stop in that Topic ends its subagents, not a background command)",
    );
    let shared = Arc::get_mut(&mut app.shared).unwrap();
    shared.config.telegram.human_request_language = crate::config::HumanRequestLanguage::Es;
    whole(
        &app,
        "Trabajo de fondo y lo que no se pudo confirmar (/stop en ese Topic termina sus subagentes, no un comando de fondo)",
    );
}

/// A being with no Telegram has only the app: there the person orders it, reads
/// how it stands and ends it, and reads there what came of it. The same message
/// sent again is the same order. With Telegram the app orders nothing.
#[tokio::test]
async fn without_telegram_the_person_orders_it_in_the_app() {
    let (mut app, db, _dir, flag) = app(true);
    app.shared
        .store
        .ensure_session(
            SessionKey::new(100, Some(1)),
            100,
            &app.shared.session_defaults,
        )
        .unwrap();
    let give = |app: &App, human: bool, n: u8, text: &str, ago: u64| {
        let binding = (app.shared.store)
            .conversation_request_binding(100, SessionKey::new(100, Some(1)))
            .unwrap()["binding"]
            .clone();
        let id = format!("019b0000-0000-7000-8000-0000000000{n:02}");
        let body = json!({"binding": binding, "id": id, "text": text, "given_ago_ms": ago});
        let verb = if human { "submit-human" } else { "submit" };
        let command = format!("{verb} {body}");
        let app = app.clone();
        async move { conversation_inputs::command_input(&app, 100, &command).await }
    };
    let send = |app: &App, human: bool, n: u8, text: &str| give(app, human, n, text, 0);
    let shown = || -> Vec<String> {
        let conn = rusqlite::Connection::open(db.path()).unwrap();
        let mut rows = conn
            .prepare("SELECT text FROM integrator_stream WHERE source='audit_log' ORDER BY seq")
            .unwrap();
        let rows = rows.query_map([], |r| r.get(0)).unwrap();
        rows.map(|r| r.unwrap()).collect()
    };
    let refused = send(&app, true, 1, "/stop all").await.unwrap_err();
    assert!(refused.to_string().contains("in Telegram"), "{refused}");
    Arc::get_mut(&mut app.shared)
        .unwrap()
        .config
        .telegram
        .enabled = false;
    let refused = send(&app, false, 1, "/stop all").await.unwrap_err();
    assert!(refused.to_string().starts_with("Only"), "{refused}");
    assert!(flag.pause().unwrap().is_none() && shown().is_empty());

    let taken = send(&app, true, 1, "/stop all").await.unwrap();
    assert_eq!(taken["phase"], "journaled");
    let row = flag.pause().unwrap().unwrap();
    assert!(row.holds(crate::engine_flag::now()) && row.person == "100");
    assert!(shown()[0].contains("until"), "{:?}", shown());
    send(&app, true, 1, "/stop all").await.unwrap();
    assert_eq!(flag.pause().unwrap(), Some(row.clone()));
    // What came of it is told once, there too.
    watch(&app).await;
    watch(&app).await;
    let told = |shown: &[String]| shown.iter().filter(|t| t.contains("0 stopped")).count();
    assert_eq!(told(&shown()), 1, "{:?}", shown());
    // That it was told is kept apart from what the page still has of it.
    (rusqlite::Connection::open(db.path()).unwrap())
        .execute(
            "DELETE FROM audit_log WHERE json_extract(details_json,'$.new_core_delivery') LIKE 'all-told-%'",
            [],
        )
        .unwrap();
    let left = shown().len();
    watch(&app).await;
    assert_eq!(shown().len(), left, "{:?}", shown());
    send(&app, true, 2, "/stop all status").await.unwrap();
    assert!(shown().last().unwrap().contains("Paused until"));
    send(&app, true, 3, "/resume all").await.unwrap();
    assert!(shown().last().unwrap().contains("go on"), "{:?}", shown());
    let ended = flag.pause().unwrap().unwrap();
    assert!(!ended.holds(crate::engine_flag::now()));
    // The first one again, after it ended, does not begin it again.
    send(&app, true, 1, "/stop all").await.unwrap();
    assert_eq!(flag.pause().unwrap(), Some(ended.clone()));
    // Nor however much they asked meanwhile, also if nobody was answered then.
    for n in 10..30 {
        send(&app, true, n, "/stop all status").await.unwrap();
    }
    send(&app, true, 1, "/stop all").await.unwrap();
    let conn = rusqlite::Connection::open(db.path()).unwrap();
    conn.execute_batch(
        "CREATE TABLE kept AS SELECT * FROM audit_log WHERE json_extract(details_json,'$.new_core_delivery') LIKE '%01';
         DELETE FROM audit_log WHERE id IN (SELECT id FROM kept);",
    )
    .unwrap();
    let answers = shown().len();
    send(&app, true, 1, "/stop all").await.unwrap();
    assert_eq!(flag.pause().unwrap(), Some(ended.clone()));
    assert_eq!(shown().len(), answers + 1);
    assert!(shown().last().unwrap().contains("had counted already"));
    let other = send(&app, true, 1, "/resume all").await.unwrap_err();
    assert!(other.to_string().contains("immutable"), "{other}");
    // One whose answer cannot be kept is not taken as done, however often.
    conn.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON audit_log WHEN NEW.action='canonical_routing_notice'
         BEGIN SELECT RAISE(ABORT, 'full'); END",
    )
    .unwrap();
    for _ in 0..2 {
        send(&app, true, 31, "/resume all").await.unwrap_err();
    }
    conn.execute_batch("DROP TRIGGER full").unwrap();
    let answers = shown().len();
    send(&app, true, 31, "/resume all").await.unwrap();
    assert_eq!(shown().len(), answers + 1);
    // A new one does.
    send(&app, true, 4, "/stop all").await.unwrap();
    let another = flag.pause().unwrap().unwrap();
    assert!(another.holds(crate::engine_flag::now()) && another.id != ended.id);
    // #1788: one that waited too long to be an order changes nothing and is not
    // kept, so the same one is a new one when the person gives it; and one that
    // was taken is answered as ever, however late it comes again.
    let answers = shown().len();
    for text in ["/resume all", "/stop all", "/stop all status"] {
        let late = give(&app, true, 40, text, 30_001).await.unwrap_err();
        assert!(late.to_string().contains("waited too long"), "{late}");
    }
    give(&app, true, 4, "/stop all", 600_000).await.unwrap();
    assert_eq!(flag.pause().unwrap(), Some(another));
    assert_eq!(shown().len(), answers);
    give(&app, true, 40, "/resume all", 30_000).await.unwrap();
    let over = flag.pause().unwrap().unwrap();
    assert!(!over.holds(crate::engine_flag::now()));
}
