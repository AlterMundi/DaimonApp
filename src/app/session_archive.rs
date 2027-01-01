//! Archive and restore exact owned sessions (#1561): the owner control
//! ('topics archive|restore|archived' over the local owner socket) and the
//! session controller operations 'archive' and 'restore'. Both write Gateway
//! state only and make no Telegram call.
use super::*;
use crate::store::{ArchiveAction, ArchiveScope, Decision, Unsettled};
use serde_json::{Value, json};

pub(super) const OWNER_USAGE: &str = "Use: topics archive --chat CHAT --request-id ID [--dismiss-unknown-attempt INSTRUCTION_UUID | --close-unsettled] --reason TEXT [--] THREAD [THREAD...] | topics restore --chat CHAT --request-id ID [--reason TEXT] [--] THREAD [THREAD...] | topics archived [--chat CHAT]";

static ARCHIVE_WRITER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The owner's own chats: the private chat with the human and the
/// Interaction chat when configured. The Interaction general is protected.
fn owner_scope(app: &App, human: i64) -> ArchiveScope {
    let mut chats = vec![human];
    let mut protected = vec![];
    if let Ok(cfg) = routing::profile(&app.shared)
        && cfg.human_id == human
    {
        chats.push(cfg.chat_id);
        protected.push(cfg.entry());
    }
    ArchiveScope {
        human,
        chats,
        protected,
    }
}

fn thread(raw: &str) -> Result<i64> {
    raw.strip_prefix('t')
        .unwrap_or(raw)
        .parse::<i64>()
        .with_context(|| format!("Not an exact thread id: {raw}. {OWNER_USAGE}"))
}

/// 'archive|restore|archived ...' after 'topics '.
pub(super) async fn owner_command(app: &App, human: i64, args: &str) -> Result<Value> {
    let tokens: Vec<&str> = args.split_whitespace().collect();
    let Some((verb, rest)) = tokens.split_first() else {
        bail!(OWNER_USAGE)
    };
    let (mut chat, mut request_id) = (None, None);
    let mut unsettled = Unsettled::Refuse;
    let (mut reason, mut threads): (Vec<&str>, Vec<i64>) = (vec![], vec![]);
    // The command arrives as one line of words, so what the owner quoted in the
    // reason cannot be told from an option. Those that decide what
    // is done with unsettled work count only before the reason; after it, they are
    // what the owner wrote.
    let (mut in_reason, mut separated, mut reason_seen) = (false, false, false);
    let mut index = 0;
    while index < rest.len() {
        match rest[index] {
            "--chat" => {
                chat = Some(rest.get(index + 1).context(OWNER_USAGE)?.parse::<i64>()?);
                index += 2;
                in_reason = false;
            }
            "--request-id" => {
                request_id = Some(*rest.get(index + 1).context(OWNER_USAGE)?);
                index += 2;
                in_reason = false;
            }
            "--reason" => {
                in_reason = true;
                reason_seen = true;
                index += 1;
            }
            "--dismiss-unknown-attempt" if !reason_seen => {
                anyhow::ensure!(unsettled == Unsettled::Refuse, "{OWNER_USAGE}");
                unsettled = Unsettled::Dismiss(uuid::Uuid::parse_str(
                    rest.get(index + 1).context(OWNER_USAGE)?,
                )?);
                index += 2;
                in_reason = false;
            }
            "--close-unsettled" if !reason_seen => {
                anyhow::ensure!(unsettled == Unsettled::Refuse, "{OWNER_USAGE}");
                unsettled = Unsettled::Close;
                index += 1;
                in_reason = false;
            }
            "--" => {
                separated = true;
                for raw in &rest[index + 1..] {
                    threads.push(thread(raw)?);
                }
                break;
            }
            token if in_reason => {
                reason.push(token);
                index += 1;
            }
            token => {
                threads.push(thread(token)?);
                index += 1;
            }
        }
    }
    // Without '--', the trailing thread ids end the reason.
    if !separated && threads.is_empty() {
        while let Some(last) = reason.last() {
            let Ok(id) = thread(last) else { break };
            threads.insert(0, id);
            reason.pop();
        }
    }
    let reason = (!reason.is_empty()).then(|| reason.join(" "));
    match *verb {
        "archived" => {
            anyhow::ensure!(
                request_id.is_none()
                    && reason.is_none()
                    && threads.is_empty()
                    && unsettled == Unsettled::Refuse,
                "{OWNER_USAGE}"
            );
            app.shared.store.session_archive_list(human, chat)
        }
        verb => {
            let action = ArchiveAction::parse(verb).context(OWNER_USAGE)?;
            let chat = chat.context(OWNER_USAGE)?;
            let request_id = request_id.context(OWNER_USAGE)?;
            apply_deciding(
                app,
                &owner_scope(app, human),
                action,
                request_id,
                reason.as_deref(),
                chat,
                &threads,
                unsettled,
            )
            .await
        }
    }
}

async fn apply(
    app: &App,
    scope: &ArchiveScope,
    action: ArchiveAction,
    request_id: &str,
    reason: Option<&str>,
    chat: i64,
    threads: &[i64],
) -> Result<Value> {
    apply_deciding(
        app,
        scope,
        action,
        request_id,
        reason,
        chat,
        threads,
        Unsettled::Refuse,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn apply_deciding(
    app: &App,
    scope: &ArchiveScope,
    action: ArchiveAction,
    request_id: &str,
    reason: Option<&str>,
    chat: i64,
    threads: &[i64],
    unsettled: Unsettled,
) -> Result<Value> {
    let _writer = ARCHIVE_WRITER.lock().await;
    let dismisses = matches!(unsettled, Unsettled::Dismiss(_));
    let _direct = if let Some(selected) = threads.first().filter(|_| dismisses) {
        let key = SessionKey {
            chat_id: chat,
            thread_id: *selected,
        };
        if threads.len() == 1
            && action == ArchiveAction::Archive
            && *selected >= 0
            && scope.chats.contains(&chat)
            && !scope.protected.contains(&key)
        {
            let route = app.shared.engine_flag.try_direct(key)?;
            anyhow::ensure!(
                route != crate::engine_flag::Route::Journaled,
                "This conversation is served by the other engine or is being handed over"
            );
            Some(app.shared.engine_flag.confirm_on_drop(route))
        } else {
            None
        }
    } else {
        None
    };
    let store = &app.shared.store;
    // What never ended is closed only where nothing can end it any more, and that
    // is so until the close is written. A request that was answered already gets
    // its receipt, whatever happened since.
    let decide = |key, work: Decision<'_>| match unsettled {
        Unsettled::Close => (app.shared.engine_flag).while_asleep(key, scope.human, work),
        _ => work(),
    };
    let mut document = store.session_archive_apply_deciding(
        scope, action, request_id, reason, chat, threads, unsettled, &decide,
    )?;
    if action != ArchiveAction::Archive {
        return Ok(document);
    }
    let replay = document["replayed"] == true;
    let mut inventory = None;
    for receipt in document["receipts"].as_array_mut().into_iter().flatten() {
        if !matches!(
            receipt["outcome"].as_str(),
            Some("archived" | "already_archived")
        ) {
            continue;
        }
        let (Some(thread), Some(session)) = (
            receipt["thread_id"].as_i64(),
            receipt["session_id"].as_i64(),
        ) else {
            continue;
        };
        let key = SessionKey {
            chat_id: chat,
            thread_id: thread,
        };
        let operation = format!("archive_console_release:{chat}:{thread}:{session}:{request_id}");
        let outcome = if let Some(previous) = store.bot_state_value(&operation)? {
            serde_json::from_str(&previous)?
        } else if replay {
            json!({"state":"not_observed","reason":"release_receipt_missing"})
        } else if !store.session_archived(key)? {
            json!({"state":"not_attempted","reason":"session_restored"})
        } else if store.claim_bot_state(
            &operation,
            r#"{"state":"unconfirmed","reason":"release_started"}"#,
        )? {
            let proof = super::silence::release_archived_console(
                app,
                scope.human,
                key,
                session,
                &mut inventory,
            )
            .await;
            store.save_bot_state(&operation, &proof.to_string())?;
            proof
        } else {
            json!({"state":"unconfirmed","reason":"release_started"})
        };
        receipt["console_release"] = outcome;
    }
    Ok(document)
}

pub(super) fn controller_capabilities(capabilities: &mut Value) {
    for (operation, description) in [
        (
            "archive",
            "Hide exact owned sessions without losing history, native binding or workspace. A separate receipt describes release of the managed Claude console; no Telegram call.",
        ),
        (
            "restore",
            "Return exact archived sessions to visible. One receipt per selector: restored, not_archived or refused. List archived sessions with targets {include_archived:true}.",
        ),
    ] {
        capabilities["operations"][operation] = json!({"arguments":{
            "selectors":"exact stable tIDs (from targets, or targets include_archived for restore), 1-100; or selector for one",
            "parent_instruction":"a direct human input of this turn that asks for it",
            "request_id":"stable caller-chosen id; a rerun returns the same receipts",
            "reason":if operation == "archive" {"why, up to 500 characters (required)"} else {"optional, up to 500 characters"}},
            "description":description});
    }
}

/// The controller operation 'archive' or 'restore' of a session in this
/// Interaction chat. 'direct_human_parent' tells whether parent_instruction
/// is a direct human input of this turn.
pub(super) async fn controller(
    app: &App,
    cfg: &crate::interaction::InteractionConfig,
    human: i64,
    operation: &str,
    arguments: &Value,
    direct_human_parent: bool,
) -> Value {
    let rejected = |reason: String| json!({"kind":format!("{operation}_rejected"),"reason":reason});
    let Some(action) = ArchiveAction::parse(operation) else {
        return rejected("Unknown operation".into());
    };
    if arguments["parent_instruction"].as_str().is_none() || !direct_human_parent {
        return rejected("parent_instruction must be a direct human input of this turn.".into());
    }
    let Some(request_id) = arguments["request_id"].as_str() else {
        return rejected("Supply a stable request_id.".into());
    };
    let raw: Vec<&Value> = match (&arguments["selectors"], &arguments["selector"]) {
        (Value::Array(items), Value::Null) => items.iter().collect(),
        (Value::Null, one @ Value::String(_)) => vec![one],
        _ => return rejected("Supply selectors (exact stable tIDs) or one selector.".into()),
    };
    let mut threads = Vec::with_capacity(raw.len());
    for selector in raw {
        let Some(id) = selector
            .as_str()
            .and_then(|s| s.strip_prefix('t'))
            .and_then(|t| t.parse::<i64>().ok())
        else {
            return rejected("Selectors must be exact stable tIDs.".into());
        };
        threads.push(id);
    }
    let scope = ArchiveScope {
        human,
        chats: vec![cfg.chat_id],
        protected: vec![cfg.entry()],
    };
    apply(
        app,
        &scope,
        action,
        request_id,
        arguments["reason"].as_str(),
        cfg.chat_id,
        &threads,
    )
    .await
    .unwrap_or_else(|error| rejected(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Telegram disabled; a listener that is never accepted proves that no
    /// Telegram call is made.
    fn app_without_telegram() -> (App, tempfile::NamedTempFile, std::net::TcpListener) {
        let (mut app, db) = super::super::tests::sample_app();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let shared = Arc::get_mut(&mut app.shared).unwrap();
        shared.config.telegram.enabled = false;
        shared.telegram = TelegramClient::new(
            String::new(),
            format!("http://{}", listener.local_addr().unwrap()),
        );
        (app, db, listener)
    }

    /// A Telegram API that answers sendChatAction with a missing thread and
    /// accepts sendMessage. Returns its base URL and the methods called.
    fn missing_thread_telegram() -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = calls.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                while let Ok(read) = stream.read(&mut buffer) {
                    if read == 0 {
                        break;
                    }
                    request.extend_from_slice(&buffer[..read]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let headers = text[..end].to_ascii_lowercase();
                        let length = headers.lines().find_map(|l| {
                            l.strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        });
                        let complete = match length {
                            Some(length) => request.len() >= end + 4 + length,
                            None if headers.contains("transfer-encoding: chunked") => {
                                text.ends_with("0\r\n\r\n")
                            }
                            None => true,
                        };
                        if complete {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&request).to_string();
                let method = text
                    .split_whitespace()
                    .nth(1)
                    .and_then(|path| path.rsplit('/').next())
                    .unwrap_or_default()
                    .to_owned();
                seen.lock().unwrap().push(method.clone());
                let (status, body) = if method == "sendChatAction" {
                    ("400 Bad Request", r#"{"ok":false,"error_code":400,"description":"Bad Request: message thread not found"}"#.to_owned())
                } else {
                    ("200 OK", r#"{"ok":true,"result":{"message_id":1,"date":0,"chat":{"id":-1001,"type":"supergroup"}}}"#.to_owned())
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (base, calls)
    }

    #[tokio::test]
    async fn a_missing_telegram_topic_is_recorded_and_its_session_kept() {
        let (mut app, _db) = super::super::tests::sample_app();
        let (base, calls) = missing_thread_telegram();
        Arc::get_mut(&mut app.shared).unwrap().telegram = TelegramClient::new("token".into(), base);
        let store = &app.shared.store;
        let defaults = super::super::tests::sample_defaults();
        let (probed, sent) = (
            SessionKey::new(-1001, Some(7)),
            SessionKey::new(-1001, Some(8)),
        );
        for key in [probed, sent] {
            store.ensure_session(key, 100, &defaults).unwrap();
            store.set_session_codex_thread(key, "native").unwrap();
        }
        let chat = crate::telegram::Chat {
            id: -1001,
            kind: "supergroup".into(),
            is_forum: Some(true),
            username: None,
            title: None,
        };
        let session = store.get_session(probed).unwrap().unwrap();
        let alive = app
            .prune_missing_forum_sessions(&chat, vec![session.clone()])
            .await
            .unwrap();
        assert!(alive.is_empty());
        // Recorded, kept, not archived; a later sync does not probe it again.
        assert!(store.topic_deleted_in_telegram(probed).unwrap());
        assert_eq!(store.get_session(probed).unwrap().unwrap().id, session.id);
        assert!(!store.session_archived(probed).unwrap());
        assert!(
            app.prune_missing_forum_sessions(&chat, vec![session])
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            calls
                .lock()
                .unwrap()
                .iter()
                .filter(|m| *m == "sendChatAction")
                .count(),
            1
        );

        let missing = anyhow::Error::new(crate::telegram::TelegramError {
            status: reqwest::StatusCode::BAD_REQUEST,
            description: "Bad Request: message thread not found".into(),
            retry_after: None,
        });
        assert!(
            app.retry_status_without_missing_thread(-1001, Some(8), "status", &missing)
                .await
                .unwrap()
        );
        assert!(store.topic_deleted_in_telegram(sent).unwrap());
        assert_eq!(
            store
                .get_session(sent)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .as_deref(),
            Some("native")
        );
        assert!(!store.session_archived(sent).unwrap());
        let inventory = store.topic_inventory(100, 7).unwrap();
        let items = inventory["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item["offer_archive"] == true));
    }

    #[tokio::test]
    async fn a_human_message_gets_an_archive_notice_without_awakening_the_topic() {
        let (mut app, _db) = super::super::tests::sample_app();
        let (base, calls) = missing_thread_telegram();
        Arc::get_mut(&mut app.shared).unwrap().telegram = TelegramClient::new("token".into(), base);
        let key = SessionKey::new(100, Some(7));
        app.shared
            .store
            .ensure_session(key, 100, &app.shared.session_defaults)
            .unwrap();
        app.shared
            .store
            .set_session_codex_thread(key, "retained-native")
            .unwrap();
        let archived = owner_command(
            &app,
            100,
            "archive --chat 100 --request-id archive-notice --reason done -- 7",
        )
        .await
        .unwrap();
        assert_eq!(archived["receipts"][0]["outcome"], "archived");
        let update = serde_json::from_value(json!({
            "update_id":17,
            "message":{"message_id":11,"date":0,"message_thread_id":7,"is_topic_message":true,
                "chat":{"id":100,"type":"private"},
                "from":{"id":100,"is_bot":false,"first_name":"Owner"},
                "text":"May I continue?"}
        }))
        .unwrap();
        Box::pin(app.process_update(update)).await.unwrap();
        assert!(app.shared.store.session_archived(key).unwrap());
        assert!(app.workers.lock().await.is_empty());
        let session = app.shared.store.get_session(key).unwrap().unwrap();
        assert_eq!(session.codex_thread_id.as_deref(), Some("retained-native"));
        assert_eq!(calls.lock().unwrap().as_slice(), &["sendMessage"]);
    }

    /// The command as its owner types it: the words of the reason stay words.
    #[tokio::test]
    async fn the_reason_of_an_archive_never_dismisses_an_attempt() {
        let (app, db, _telegram) = app_without_telegram();
        let store = &app.shared.store;
        let session = store
            .ensure_session(
                SessionKey::new(100, Some(7)),
                100,
                &super::super::tests::sample_defaults(),
            )
            .unwrap()
            .id;
        let instruction = uuid::Uuid::new_v4().to_string();
        let native = uuid::Uuid::new_v4().to_string();
        let side = rusqlite::Connection::open(db.path()).unwrap();
        side.execute(
            "INSERT INTO turns(session_id,from_user_id,prompt,status,started_at,execution_harness,native_thread_id)
             VALUES(?1,100,'retained','failed','test','claude',?2)",
            rusqlite::params![session, native],
        )
        .unwrap();
        let turn = side.last_insert_rowid();
        side.execute(
            "INSERT INTO turn_failure_reasons(turn_id,reason) VALUES(?1,'console_draft_unconfirmed')",
            [turn],
        )
        .unwrap();
        side.execute(
            "INSERT INTO interaction_sources(id,human_id,update_id,channel,event_id,origin_chat,origin_thread,origin_message,doc,created_at)
             VALUES('original',100,198,'telegram:fixture','event',100,7,13,'{}','test')",
            [],
        )
        .unwrap();
        side.execute(
            "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
             VALUES(?1,'original',?2,1,'uncertain',?3,'fixture')",
            rusqlite::params![
                instruction,
                session,
                json!({"phase":"uncertain","local_turn":turn,"native_thread":native}).to_string()
            ],
        )
        .unwrap();
        side.execute(
            "INSERT INTO bot_state(key,value) VALUES(?1,json_quote(?2))",
            rusqlite::params![format!("execution_root:{turn}"), instruction],
        )
        .unwrap();
        let phase = || -> String {
            side.query_row(
                "SELECT phase FROM interaction_instructions WHERE id=?1",
                [&instruction],
                |r| r.get(0),
            )
            .unwrap()
        };
        let run = |tail: &[&str]| {
            let args: Vec<String> = [
                "telecodex",
                "--control",
                "gateway.toml",
                "topics",
                "archive",
                "--chat",
                "100",
                "--request-id",
            ]
            .iter()
            .chain(tail)
            .map(|word| word.to_string())
            .collect();
            let command = crate::owner_control_command(&args).unwrap();
            let app = app.clone();
            async move { stopping::command(&app, 100, &command, None).await }
        };
        let quoted = format!("NO usar --dismiss-unknown-attempt {instruction}");

        let refused = run(&["said-no", "--reason", &quoted, "--", "7"])
            .await
            .unwrap();
        assert_eq!(refused["receipts"][0]["detail"], "unsettled_work");
        assert_eq!(phase(), "uncertain");
        // Another option in between does not make it one either.
        assert!(
            run(&[
                "said-no-2",
                "--reason",
                "NO",
                "--chat",
                "100",
                "--dismiss-unknown-attempt",
                &instruction,
                "--",
                "7",
            ])
            .await
            .is_err()
        );
        assert_eq!(phase(), "uncertain");

        let archived = run(&[
            "said-yes",
            "--dismiss-unknown-attempt",
            &instruction,
            "--reason",
            &quoted,
            "--",
            "7",
        ])
        .await
        .unwrap();
        let receipt = &archived["receipts"][0];
        assert_eq!(receipt["outcome"], "archived");
        assert_eq!(receipt["dismissal"]["reason"], quoted);
        assert_eq!(phase(), "cancelled");
    }

    #[tokio::test]
    async fn unsettled_work_is_closed_only_in_a_topic_that_sleeps() {
        use crate::engine_flag::{EngineFlag, EngineFlagConfig, EntryPoint, IngressKind};
        let (mut app, db, _telegram) = app_without_telegram();
        let topic = SessionKey::new(100, Some(7));
        let defaults = super::super::tests::sample_defaults();
        let session = (app.shared.store.ensure_session(topic, 100, &defaults))
            .unwrap()
            .id;
        let side = rusqlite::Connection::open(db.path()).unwrap();
        side.execute(
            "INSERT INTO interaction_sources(id,human_id,channel,event_id,origin_chat,origin_thread,doc,created_at)
             VALUES('original',100,'telegram:fixture','event',100,7,'{}','test')",
            [],
        )
        .unwrap();
        side.execute(
            "INSERT INTO interaction_instructions(id,input_id,session_id,sequence,phase,doc,instance_id)
             VALUES('left','original',?1,1,'uncertain','{}','fixture')",
            [session],
        )
        .unwrap();
        let run = |app: &App, words: &str| {
            let (app, words) = (app.clone(), format!("topics archive --chat 100 {words}"));
            async move { stopping::command(&app, 100, &words, None).await }
        };
        let close = "--close-unsettled --reason not used -- 7";
        // The old engine runs: it can still end what it left.
        assert!(
            run(&app, &format!("--request-id on {close}"))
                .await
                .is_err()
        );

        let dir = tempfile::tempdir().unwrap();
        let off = |name: &str| {
            let config = EngineFlagConfig {
                store: dir.path().join(name),
                topics: vec!["*".into()],
                cross_engine: false,
                doors: Default::default(),
                new_topic_door: None,
                old_engine_off: true,
                global_stop: None,
                goes_on: Default::default(),
            };
            EngineFlag::open(Some(&config)).unwrap()
        };
        let set = |app: &mut App, flag: EngineFlag| {
            Arc::get_mut(&mut app.shared).unwrap().engine_flag = flag.into();
        };
        // Something waits to open it.
        let flag = off("waits.sqlite");
        let said = || json!({"text": "Hello", "author": 100, "client_id": "one"});
        flag.admit(topic, EntryPoint::Web, IngressKind::Human, "web:one", said)
            .unwrap();
        set(&mut app, flag);
        assert!(
            run(&app, &format!("--request-id waits {close}"))
                .await
                .is_err()
        );

        // A Stop that nobody took waits too, although nothing else does.
        let flag = off("stopped.sqlite");
        let stop = || json!({"op": "stop", "author": 100});
        flag.stop_or_keep(topic, EntryPoint::Telegram, "tg:stop", stop, || Ok(true))
            .unwrap();
        assert!(flag.held(100).unwrap().is_empty());
        set(&mut app, flag);
        assert!(
            run(&app, &format!("--request-id stopped {close}"))
                .await
                .is_err()
        );

        // So does one that asked something here before it moved: it has no
        // number, opens nothing, and still waits.
        let flag = off("asked.sqlite");
        let mut kept =
            daimon_engine_flag::FlagStore::open(&dir.path().join("asked.sqlite")).unwrap();
        let one = daimon_engine_flag::Obligation {
            id: "asked".into(),
            requester: daimon_engine_flag::ConversationKey::topic(100, 1),
            executor: daimon_engine_flag::ConversationKey::topic(100, 7),
            instruction: "left".into(),
            author: json!({"kind": "session_request"}),
            state: "open".into(),
            epoch: String::new(),
        };
        kept.register_obligation(&one, 1).unwrap();
        assert!(flag.held(100).unwrap().is_empty());
        set(&mut app, flag);
        assert!(
            run(&app, &format!("--request-id asked-there {close}"))
                .await
                .is_err()
        );
        let untouched: i64 = side
            .query_row(
                "SELECT (SELECT count(*) FROM session_archive_receipts)
                 + (SELECT count(*) FROM interaction_instructions WHERE phase!='uncertain')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(untouched, 0);

        set(&mut app, off("sleeps.sqlite"));
        // Another conversation still waits for what it asked here, as only this
        // store has it: closing the message would leave it waiting for ever.
        side.execute(
            "INSERT INTO interaction_session_requests(id,human_id,caller_chat,caller_topic,parent_instruction,target_instruction,phase,doc)
             VALUES('asked',100,100,1,'asker','left','requested','{}')",
            [],
        )
        .unwrap();
        let asked = run(&app, &format!("--request-id asked {close}"))
            .await
            .unwrap();
        assert_eq!(asked["receipts"][0]["outcome"], "refused");
        assert_eq!(asked["receipts"][0]["detail"], "open_request");
        assert!(!app.shared.store.session_archived(topic).unwrap());
        let phase: String = side
            .query_row("SELECT phase FROM interaction_instructions", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(phase, "uncertain");
        side.execute(
            "UPDATE interaction_session_requests SET phase='returned'",
            [],
        )
        .unwrap();
        // The same request has its answer; the next one below is decided anew.
        let again = run(&app, &format!("--request-id asked {close}"))
            .await
            .unwrap();
        assert_eq!(again["receipts"], asked["receipts"]);
        // After the reason they are words of it, and one decision is taken.
        let quoted = "--request-id quoted --reason do not --close-unsettled -- 7";
        let refused = run(&app, quoted).await.unwrap();
        assert_eq!(refused["receipts"][0]["detail"], "unsettled_work");
        let both = format!(
            "--request-id both --dismiss-unknown-attempt {} {close}",
            uuid::Uuid::new_v4()
        );
        assert!(run(&app, &both).await.is_err());
        let done = run(&app, &format!("--request-id close {close}"))
            .await
            .unwrap();
        let receipt = &done["receipts"][0];
        assert_eq!(receipt["outcome"], "archived");
        assert_eq!(
            receipt["closed_unsettled"]["phases_before"]["uncertain"][0],
            "left"
        );
        let phase: String = side
            .query_row("SELECT phase FROM interaction_instructions", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(phase, "cancelled");

        // A request that was answered gets its receipt, whatever waits by then,
        // also after a restore; it is not another decision.
        let restore = "topics restore --chat 100 --request-id back -- 7";
        stopping::command(&app, 100, restore, None).await.unwrap();
        let flag = off("waits-again.sqlite");
        flag.admit(topic, EntryPoint::Web, IngressKind::Human, "web:two", said)
            .unwrap();
        set(&mut app, flag);
        let again = run(&app, &format!("--request-id close {close}"))
            .await
            .unwrap();
        assert_eq!(again["replayed"], true);
        assert_eq!(again["receipts"][0]["outcome"], "archived");
        assert_eq!(
            again["receipts"][0]["closed_unsettled"],
            receipt["closed_unsettled"]
        );
        assert!(!app.shared.store.session_archived(topic).unwrap());
        let refused = "--request-id busy --close-unsettled --reason not used -- 7";
        set(&mut app, off("sleeps-again.sqlite"));
        side.execute("UPDATE sessions SET busy=1", []).unwrap();
        let first = run(&app, refused).await.unwrap();
        side.execute("UPDATE sessions SET busy=0", []).unwrap();
        set(&mut app, EngineFlag::disabled());
        let again = run(&app, refused).await.unwrap();
        assert_eq!(again["receipts"], first["receipts"]);
        assert_eq!(again["receipts"][0]["detail"], "unsettled_work");
        assert!(
            run(
                &app,
                "--request-id busy --close-unsettled --reason not used -- 8"
            )
            .await
            .is_err()
        );

        // What a topic left in this engine before it moved is closed the same way.
        let moved = off("moved.sqlite");
        daimon_engine_flag::FlagStore::open(&dir.path().join("moved.sqlite"))
            .unwrap()
            .assign(
                &daimon_engine_flag::ConversationKey::topic(100, 7),
                daimon_engine_flag::Engine::New,
                1,
            )
            .unwrap();
        set(&mut app, moved);
        side.execute(
            "UPDATE interaction_instructions SET phase='retained_unsent'",
            [],
        )
        .unwrap();
        let done = run(&app, &format!("--request-id moved {close}"))
            .await
            .unwrap();
        let receipt = &done["receipts"][0];
        assert_eq!(receipt["outcome"], "archived");
        assert_eq!(
            receipt["closed_unsettled"]["phases_before"]["retained_unsent"][0],
            "left"
        );
        assert!(app.shared.store.session_archived(topic).unwrap());
    }

    #[tokio::test]
    async fn owner_archives_a_private_chat_without_telegram_and_restores_it() {
        let (app, _db, telegram) = app_without_telegram();
        let store = &app.shared.store;
        let defaults = super::super::tests::sample_defaults();
        let private = SessionKey::new(100, None);
        store.ensure_session(private, 100, &defaults).unwrap();
        store
            .set_session_codex_thread(private, "native-private")
            .unwrap();
        for topic in 1..=75 {
            store
                .ensure_session(SessionKey::new(100, Some(topic)), 100, &defaults)
                .unwrap();
        }
        let threads = (1..=75)
            .map(|t| t.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        // The reason may hold several words; the trailing ids are the selection.
        let batch = stopping::command(
            &app,
            100,
            &format!(
                "topics archive --chat 100 --request-id batch-75 --reason no longer used {threads}"
            ),
            None,
        )
        .await
        .unwrap();
        let receipts = batch["receipts"].as_array().unwrap();
        assert_eq!(receipts.len(), 75);
        assert!(receipts.iter().all(|r| r["outcome"] == "archived"));
        // Well within the owner socket's 256 KiB reply bound.
        assert!(
            batch.to_string().len() < 16 * 1024,
            "{}",
            batch.to_string().len()
        );
        let rerun = stopping::command(
            &app,
            100,
            &format!(
                "topics archive --chat 100 --request-id batch-75 --reason no longer used {threads}"
            ),
            None,
        )
        .await
        .unwrap();
        assert_eq!(rerun["receipts"], batch["receipts"]);
        assert_eq!(rerun["replayed"], true);

        let private_batch = stopping::command(
            &app,
            100,
            "topics archive --chat 100 --request-id private-1 --reason old private chat -- 0 404",
            None,
        )
        .await
        .unwrap();
        assert_eq!(private_batch["receipts"][0]["outcome"], "archived");
        assert_eq!(private_batch["receipts"][1]["detail"], "unknown_session");
        let foreign = stopping::command(
            &app,
            100,
            "topics archive --chat -100555 --request-id foreign-1 --reason x -- 1",
            None,
        )
        .await
        .unwrap();
        assert_eq!(foreign["receipts"][0]["detail"], "foreign_chat");

        let listed = stopping::command(&app, 100, "topics archived --chat 100", None)
            .await
            .unwrap();
        assert_eq!(listed["items"].as_array().unwrap().len(), 76);
        assert!(
            stopping::command(&app, 100, "topics list 7", None)
                .await
                .unwrap()["items"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        // A human message in an archived topic still finds its session as is.
        assert_eq!(
            store
                .get_session(private)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .as_deref(),
            Some("native-private")
        );

        let restored = stopping::command(
            &app,
            100,
            "topics restore --chat 100 --request-id restore-1 0 t1",
            None,
        )
        .await
        .unwrap();
        assert_eq!(restored["receipts"][0]["outcome"], "restored");
        assert_eq!(restored["receipts"][1]["outcome"], "restored");
        let stale = stopping::command(
            &app,
            100,
            "topics restore --chat 100 --request-id restore-2 0",
            None,
        )
        .await
        .unwrap();
        assert_eq!(stale["receipts"][0]["outcome"], "not_archived");
        let visible = stopping::command(&app, 100, "topics list 7", None)
            .await
            .unwrap();
        assert_eq!(visible["items"].as_array().unwrap().len(), 2);
        assert_eq!(
            store
                .get_session(private)
                .unwrap()
                .unwrap()
                .codex_thread_id
                .as_deref(),
            Some("native-private")
        );

        assert_eq!(
            telegram.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        // Usage errors and the paired Telegram route.
        assert!(
            stopping::command(
                &app,
                100,
                "topics archive --request-id x --reason y 1",
                None
            )
            .await
            .is_err()
        );
        assert!(
            stopping::command(
                &app,
                100,
                "topics archive --chat 100 --request-id x 1",
                None
            )
            .await
            .is_err()
        );
        for denied in [
            "topics archive --chat 100 --request-id t --reason r 1",
            "topics restore --chat 100 --request-id t 1",
            "topics archived",
        ] {
            let error = stopping::telegram_command(&app, 100, denied, None)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("require the local owner socket"));
        }
    }

    #[tokio::test]
    async fn controller_archive_requires_a_direct_human_parent_and_exact_selectors() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let defaults = super::super::tests::sample_defaults();
        let (mut app, _db) = super::super::tests::sample_app();
        Arc::get_mut(&mut app.shared).unwrap().store =
            crate::store::Store::open(file.path(), &[100, 101], &defaults).unwrap();
        let store = &app.shared.store;
        let cfg: crate::interaction::InteractionConfig = serde_json::from_value(
            json!({"human_id":100,"chat_id":-1001,"topic_id":1,"targets":[{"name":"Work","topic_id":7}]}),
        )
        .unwrap();
        for (topic, owner) in [(1, 100), (7, 100), (8, 100), (9, 101)] {
            store
                .ensure_session(SessionKey::new(-1001, Some(topic)), owner, &defaults)
                .unwrap();
        }
        let args = json!({"selectors":["t7","t8","t9","t1"],"parent_instruction":"input-1","request_id":"ctl-1","reason":"done"});
        let refused = controller(&app, &cfg, 100, "archive", &args, false).await;
        assert_eq!(refused["kind"], "archive_rejected");
        assert!(
            refused["reason"]
                .as_str()
                .unwrap()
                .contains("direct human input")
        );
        let mut missing = args.clone();
        missing
            .as_object_mut()
            .unwrap()
            .remove("parent_instruction");
        assert_eq!(
            controller(&app, &cfg, 100, "archive", &missing, true).await["kind"],
            "archive_rejected"
        );
        let names = json!({"selectors":["Work"],"parent_instruction":"input-1","request_id":"ctl-0","reason":"done"});
        assert_eq!(
            controller(&app, &cfg, 100, "archive", &names, true).await["kind"],
            "archive_rejected"
        );
        assert!(
            !store
                .session_archived(SessionKey::new(-1001, Some(7)))
                .unwrap()
        );

        let done = controller(&app, &cfg, 100, "archive", &args, true).await;
        let outcomes = done["receipts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["outcome"].as_str().unwrap(), r["detail"].as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            outcomes,
            vec![
                ("archived", None),
                ("archived", None),
                ("refused", Some("not_owned")),
                ("refused", Some("entry_conversation"))
            ]
        );
        assert_eq!(
            controller(&app, &cfg, 100, "archive", &args, true).await["receipts"],
            done["receipts"]
        );
        assert!(store.interaction_target_labels(&cfg).unwrap().is_empty());
        let restore = json!({"selector":"t7","parent_instruction":"input-2","request_id":"ctl-2"});
        assert_eq!(
            controller(&app, &cfg, 100, "restore", &restore, true).await["receipts"][0]["outcome"],
            "restored"
        );
        assert_eq!(store.interaction_target_labels(&cfg).unwrap().len(), 1);
    }
}
