//! A finite, human-invoked Stop coordinator, independent of any model turn.
use super::*;
use crate::store::{StopOperation, StopTarget};
use serde_json::{Value, json};

/// Its own function, so that the profile is not a local of `command`, whose
/// poll frame every owner command pays for.
fn delivery_status(app: &App, human: i64, id: &str) -> Result<Value> {
    let store = &app.shared.store;
    let cfg = match &app.shared.config.interaction {
        Some(base) => Some(store.interaction_profile(base)?),
        None => None,
    };
    store.original_delivery_status(id, human, cfg.as_ref())
}

pub(super) async fn command(
    app: &App,
    human: i64,
    args: &str,
    // What a client marks its request with; no command here begins an operation.
    _nonce: Option<String>,
) -> Result<Value> {
    if is_global_stop(args) {
        bail!(
            "Stopping everything is no command and no listing: only the person orders it, with /stop all in Telegram. Nothing was stopped. `topics list DAYS` lists."
        );
    }
    if args == "arbiter usage" || args.starts_with("arbiter usage ") {
        let cfg = routing::boxed_profile(&app.shared)?;
        anyhow::ensure!(cfg.human_id == human, "Arbiter usage owner mismatch");
        let limit = match args.strip_prefix("arbiter usage ") {
            Some(raw) => raw.trim().parse::<usize>()?,
            None => 50,
        };
        return app.shared.store.arbiter_usage_log(human, limit);
    }
    if args == "coordination graph" || args.starts_with("coordination graph ") {
        let cfg = routing::boxed_profile(&app.shared)?;
        anyhow::ensure!(cfg.human_id == human, "Coordination graph owner mismatch");
        let raw = args.strip_prefix("coordination graph ").unwrap_or("{}");
        anyhow::ensure!(
            raw.len() <= 1024,
            "Coordination graph selection is too large"
        );
        let query = serde_json::from_str(raw)?;
        return Ok(serde_json::to_value(app.shared.store.coordination_graph(
            human,
            cfg.chat_id,
            None,
            query,
        )?)?);
    }
    // #1785: a conversation the new core owns reaches the general's duties
    // here, with no turn of this Gateway (new_core_controller.rs).
    if let Some(selected) = args.strip_prefix("new-core controller ") {
        return boxed(|| super::new_core_controller::command(app, human, selected)).await;
    }
    if args.starts_with("topics archive ")
        || args.starts_with("topics restore ")
        || args == "topics archived"
        || args.starts_with("topics archived ")
    {
        return boxed(|| {
            super::session_archive::owner_command(app, human, &args["topics ".len()..])
        })
        .await;
    }
    if let Some(days) = args.strip_prefix("topics list ") {
        return app.shared.store.topic_inventory(human, days.parse()?);
    }
    if args == "topics publications" {
        return app.shared.store.topic_publication_inventory(human);
    }
    #[cfg(target_os = "linux")]
    if let Some(selected) = args.strip_prefix("owner-action ") {
        return boxed(|| private_projection::owner(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("heartbeat ") {
        return boxed(|| heartbeat::owner(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("matrix ") {
        return boxed(|| matrix::owner(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("presentation ") {
        return presentation::owner_view(app, human, selected).await;
    }
    if let Some(selected) = args.strip_prefix("requests ") {
        return boxed(|| conversation_requests::command(app, human, selected)).await;
    }
    if let Some(selected) = args.strip_prefix("input retire-unsent ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return app.shared.store.original_owner_retire_unsent(&id, human);
    }
    if let Some(selected) = args.strip_prefix("input delivery ") {
        let id = Uuid::parse_str(selected)?.to_string();
        anyhow::ensure!(id == selected, "Expected an exact retained instruction ID");
        return delivery_status(app, human, &id);
    }
    if let Some(selected) = args.strip_prefix("input ") {
        // Boxed: the input command's future is large, and callers that await
        // this dispatcher inline (tests' block_on, owner routes) keep it off
        // their stack.
        return boxed(|| conversation_inputs::command(app, human, selected)).await;
    }
    // No turn of this Gateway goes on after a Stop: to resume it is to let go
    // of what it holds.
    if args == "resume"
        || args.starts_with("resume ")
        || args == "release"
        || args.starts_with("release ")
    {
        let id = match args.split_once(' ') {
            Some((_, id)) => id.trim().to_string(),
            None => app
                .shared
                .store
                .stop_latest(human)?
                .context("No Stop operation to release")?,
        };
        let mut op = app.shared.store.stop_read(human, &id)?;
        let previous = op.phase.clone();
        if matches!(
            previous.as_str(),
            "resumed" | "resumed_with_failures" | "released" | "superseded"
        ) {
            return Ok(public_status(app, &op));
        }
        op.phase = "released".into();
        app.shared.store.stop_save(&op, &previous)?;
        return Ok(public_status(app, &op));
    }
    if args == "status" {
        let mut told = match app.shared.store.stop_latest(human)? {
            Some(id) => public_status(app, &app.shared.store.stop_read(human, &id)?),
            None => json!({"state":"no_operation"}),
        };
        told["global_stop"] = json!(super::stop_all::is_on(&app.shared));
        return Ok(told);
    }
    if let Some(id) = args.strip_prefix("status ") {
        let op = app.shared.store.stop_read(human, id.trim())?;
        return Ok(public_status(app, &op));
    }
    bail!("Usage: /stop status ID | /stop release ID. Bare /stop stops this topic's turn.")
}
/// Every spelling of a Stop of everything. On 2026-12-08 an agent's probe sent a
/// bare `all` here, meant as a listing, and every conversation was held for 51
/// minutes. Only `super::stop_all` orders one, by the person's own message.
fn is_global_stop(args: &str) -> bool {
    let words = args.split_whitespace().collect::<Vec<_>>();
    matches!(words.as_slice(), [one] if one.eq_ignore_ascii_case("all"))
        || matches!(words.as_slice(), [stop, all] if stop.eq_ignore_ascii_case("stop") && all.eq_ignore_ascii_case("all"))
}

fn public_status(app: &App, op: &StopOperation) -> Value {
    json!({"schema":"telecodex.session-control/v1","operation":op.id,"state":op.phase,"scope":"this receiving provider's owned conversations","external_processes":"not certified by native turn status","subagents":"native descendants are enumerated and observed; recovery is delegated to the resumed parent, not claimed from queue admission","targets":op.targets.iter().map(|t|json!({"topic":t.key.thread_id,"state":t.phase,"detail":t.reason,"restart_notice":app.shared.store.bot_state_value(&notice_key(op,t,"before")).ok().flatten(),"return_notice":app.shared.store.bot_state_value(&notice_key(op,t,"after")).ok().flatten()})).collect::<Vec<_>>()})
}
fn notice_key(op: &StopOperation, t: &StopTarget, kind: &str) -> String {
    format!(
        "stop_notice:{}:{kind}:{}:{}",
        op.id, t.key.chat_id, t.key.thread_id
    )
}

#[cfg(unix)]
pub(super) async fn start_control_socket(
    app: App,
    inherited_owner: Option<tokio::net::UnixListener>,
) -> Result<()> {
    serve_control_socket(app, inherited_owner, super::control_places::Places::new()).await
}

#[cfg(unix)]
async fn serve_control_socket(
    app: App,
    inherited_owner: Option<tokio::net::UnixListener>,
    places: super::control_places::Places,
) -> Result<()> {
    use super::control_places::{self, TRANSFER};
    use tokio::io::AsyncWriteExt;
    let Some(config) = app.shared.config.session_control.clone() else {
        return Ok(());
    };
    let listener = match inherited_owner {
        Some(listener) => listener,
        None => crate::control_client::bind_owner(&config.socket_path).await?,
    };
    let uid = unsafe { libc::geteuid() };
    let telegram = app.shared.config.telegram.external_polling.then(|| {
        Arc::new(Mutex::new(super::telegram_ingress::TelegramGateway::new(
            app.clone(),
        )))
    });
    tokio::spawn(async move {
        while let Some(connection) = places.connection().await {
            let (mut stream, _) = match listener.accept().await {
                Ok(value) => value,
                Err(_) => break,
            };
            if !stream.peer_cred().is_ok_and(|cred| cred.uid() == uid) {
                continue;
            }
            let places = places.clone();
            let app = app.clone();
            let human = config.human_id;
            let telegram = telegram.clone();
            tokio::spawn(async move {
                let _connection = connection;
                let limit = if telegram.is_some() {
                    crate::tele_daimon::INGRESS_FRAME_LIMIT
                } else {
                    262144
                };
                let received = tokio::time::timeout(
                    TRANSFER,
                    control_places::receive(&stream, limit as usize),
                )
                .await;
                let request = match &received {
                    Ok(Ok(raw)) if !raw.is_empty() && (raw.len() as u64) < limit => {
                        Some(serde_json::from_slice::<Value>(raw))
                    }
                    _ => None,
                };
                let n = received.map_or(0, |raw| raw.map_or(0, |raw| raw.len() + 1));
                // Read, and only now a place: a client that sends nothing, or
                // does not take its answer, keeps none from the others, and
                // what cannot be served does not wait for one.
                let mut place = None;
                if let Some(Ok(request)) = &request {
                    place = if control_places::of_delivery(request) {
                        places.delivery().await
                    } else if control_places::of_transport(request) {
                        places.transport().await
                    } else {
                        places.work().await
                    };
                    if place.is_none() && !control_places::reads_busy(request) {
                        // Its newline unread: reset, as it always was.
                        return;
                    }
                }
                control_places::settle(&stream);
                let asked = match &request {
                    Some(Ok(request)) if control_places::of_delivery(request) => {
                        Some(request.clone())
                    }
                    _ => None,
                };
                let reply = match request {
                    Some(Ok(_)) if place.is_none() => control_places::busy(),
                    Some(request) => {
                        match request {
                            Ok(v) if v.get("telegram_ingress").is_some() => {
                                let result = async {
                                    let gateway = telegram
                                        .as_ref()
                                        .context("External Telegram polling is disabled")?;
                                    anyhow::ensure!(
                                        v.as_object().is_some_and(|object| object.len() == 1),
                                        "Invalid ingress envelope"
                                    );
                                    let request =
                                        serde_json::from_value(v["telegram_ingress"].clone())
                                            .context(crate::tele_daimon::UNPARSED_INGRESS)?;
                                    gateway.lock().await.external(request).await
                                }
                                .await;
                                match result {
                                    Ok(value) => json!({"ok":true,"result":value}),
                                    Err(error) => json!({"ok":false,"error":error.to_string()}),
                                }
                            }
                            Ok(v) if control_places::of_delivery(&v) => {
                                super::delivery::answer(&app, &v).await
                            }
                            // The owner-socket binding of daimon.gateway-client/v1.
                            // Its answer is the bare v1 receipt or typed refusal.
                            Ok(v) if v.get("gateway_client").is_some() => {
                                let reply = match telegram.as_ref() {
                                    _ if v.as_object().is_none_or(|object| object.len() != 1) => {
                                        crate::tele_daimon::GatewayClientReply::refusal(
                                            "invalid_envelope",
                                            None,
                                        )
                                    }
                                    None => crate::tele_daimon::GatewayClientReply::refusal(
                                        "unavailable",
                                        None,
                                    ),
                                    Some(gateway) => {
                                        gateway
                                            .lock()
                                            .await
                                            .gateway_client(v["gateway_client"].clone())
                                            .await
                                    }
                                };
                                serde_json::to_value(reply).unwrap_or_else(
                                    |_| json!({"ok":false,"error":"Invalid client API reply"}),
                                )
                            }
                            Ok(v) if n <= 32768 && v.get("activity_telegram").is_some() => {
                                let result = async {
                                    anyhow::ensure!(
                                        v.as_object().is_some_and(|object| object.len() == 1),
                                        "Invalid Activity Telegram envelope"
                                    );
                                    let request =
                                        serde_json::from_value(v["activity_telegram"].clone())
                                            .context("Invalid Activity Telegram request")?;
                                    super::activity_telegram::project(&app, request).await
                                }
                                .await;
                                match result {
                                    Ok(value) => json!({"ok":true,"result":value}),
                                    Err(error) => json!({"ok":false,"error":error.to_string()}),
                                }
                            }
                            Ok(v) if n <= 262144 && v.get("sessions_telegram").is_some() => {
                                let result = async {
                                    let gateway = telegram
                                        .as_ref()
                                        .context("External Telegram polling is disabled")?;
                                    anyhow::ensure!(
                                        v.as_object().is_some_and(|object| object.len() == 1),
                                        "Invalid Sessions Telegram envelope"
                                    );
                                    let request =
                                        serde_json::from_value(v["sessions_telegram"].clone())
                                            .context("Invalid Sessions Telegram request")?;
                                    super::telegram_ingress::sessions_telegram(
                                        &app, human, gateway, request,
                                    )
                                    .await
                                }
                                .await;
                                match result {
                                    Ok(value) => json!({"ok":true,"result":value}),
                                    Err(error) => json!({"ok":false,"error":error.to_string()}),
                                }
                            }
                            Ok(v) if n <= 262144 => match command(
                                &app,
                                human,
                                v["command"].as_str().unwrap_or(""),
                                v["nonce"].as_str().map(str::to_string),
                            )
                            .await
                            {
                                Ok(value) => json!({"ok":true,"result":value}),
                                Err(error) => json!({"ok":false,"error":error.to_string()}),
                            },
                            _ => json!({"ok":false,"error":"Invalid control request"}),
                        }
                    }
                    _ => json!({"ok":false,"error":"Control request unavailable or oversized"}),
                };
                let mut bytes = serde_json::to_vec(&reply).unwrap_or_default();
                if bytes.len() > 262143 {
                    bytes = br#"{"ok":false,"error":"Control response exceeds receiving bound"}"#
                        .to_vec();
                }
                bytes.push(b'\n');
                drop(place);
                let written = tokio::time::timeout(TRANSFER, stream.write_all(&bytes)).await;
                if let Some(asked) = asked
                    && !matches!(written, Ok(Ok(())))
                {
                    super::delivery::not_handed(&app, &asked, &reply);
                }
            });
        }
    });
    Ok(())
}
#[cfg(not(unix))]
pub(super) async fn start_control_socket(app: App) -> Result<()> {
    if app.shared.config.session_control.is_some() {
        bail!("Owner-local session control requires Unix");
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod control_socket_tests {
    use super::super::control_places::Places;
    use super::*;
    use std::path::PathBuf;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixStream;

    async fn served(places: Places) -> (tempfile::TempDir, tempfile::NamedTempFile, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = root.path().join("owner.sock");
        let (mut app, db) = super::super::tests::sample_app();
        Arc::get_mut(&mut app.shared)
            .unwrap()
            .config
            .session_control = Some(crate::config::SessionControlConfig {
            socket_path: socket.clone(),
            human_id: 100,
        });
        serve_control_socket(app, None, places).await.unwrap();
        (root, db, socket)
    }

    /// What a client that writes `request` reads, to the end.
    async fn asked(socket: &std::path::Path, request: &[u8]) -> std::io::Result<String> {
        let mut stream = UnixStream::connect(socket).await?;
        stream.write_all(request).await?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await?;
        Ok(answer)
    }

    /// Review of #1935: earlier clients take any `ok: false` for final and ask
    /// again on a reset. Busy is said only to one that says it reads it.
    #[tokio::test]
    async fn a_busy_socket_resets_the_clients_that_do_not_read_busy() {
        let places = Places::of(0, Duration::from_secs(4));
        let (_root, _db, socket) = served(places.clone()).await;
        let mut held = Vec::new();
        for _ in 0..4 {
            held.push(places.work().await.unwrap());
        }
        let command = json!({"command":"topics list 1","nonce":null});
        let mut long = command.clone();
        long["padding"] = json!("x".repeat(200_000));
        let envelope = json!({"sessions_telegram":{"operation":"status"}});
        for earlier in [&command, &long, &envelope] {
            let error = asked(&socket, format!("{earlier}\n").as_bytes())
                .await
                .unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
        }
        let mut current = command.clone();
        current["accepts"] = json!(["busy"]);
        let answer = asked(&socket, format!("{current}\n").as_bytes()).await;
        let answer: Value = serde_json::from_str(&answer.unwrap()).unwrap();
        assert_eq!(
            (&answer["ok"], &answer["busy"]),
            (&json!(false), &json!(true))
        );
        // This release's client, in the words the callers of earlier ones know.
        let error = crate::control_client::request(&socket, command.clone())
            .await
            .unwrap_err();
        assert!(
            format!("{error:?}").contains("Connection reset"),
            "{error:?}"
        );
        // What cannot be served is answered, and waits for no place.
        let answer = asked(&socket, b"not json\n").await.unwrap();
        assert!(answer.contains("Invalid control request"), "{answer}");
        held.clear();
        let answer = asked(&socket, format!("{command}\n").as_bytes()).await;
        assert!(answer.unwrap().contains("\"ok\":true"));
    }

    /// #1928: past four connections the socket dropped the rest unread. With
    /// eight clients that send nothing and eight that never read an answer,
    /// twenty more at once are all answered, before the silent ones time out.
    #[tokio::test]
    async fn more_than_four_clients_at_once_are_all_answered() {
        let (_root, _db, socket) = served(Places::new()).await;
        let request = b"{\"command\":\"topics list 1\"}\n";
        let started = std::time::Instant::now();
        let mut idle = Vec::new();
        for n in 0..16 {
            let mut stream = UnixStream::connect(&socket).await.unwrap();
            if n % 2 == 1 {
                stream.write_all(request).await.unwrap();
            }
            idle.push(stream);
        }
        let clients: Vec<_> = (0..20)
            .map(|_| {
                let socket = socket.clone();
                tokio::spawn(async move {
                    let mut stream = UnixStream::connect(&socket).await.unwrap();
                    stream.write_all(request).await.unwrap();
                    let mut answer = String::new();
                    BufReader::new(stream).read_line(&mut answer).await.unwrap();
                    serde_json::from_str::<Value>(&answer).unwrap()
                })
            })
            .collect();
        for client in clients {
            let answer = client.await.unwrap();
            assert_eq!(answer["ok"], true, "{answer}");
        }
        assert!(started.elapsed() < Duration::from_secs(4));
        // One that sends nothing is told so, not reset.
        let mut answer = String::new();
        BufReader::new(idle.remove(0))
            .read_line(&mut answer)
            .await
            .unwrap();
        assert!(answer.contains("Control request unavailable"), "{answer}");
    }
}
