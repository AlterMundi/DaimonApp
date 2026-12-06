//! Telegram transport. The Gateway acknowledges admission before TeleDaimon
//! advances the polling cursor.
use std::{future::Future, path::Path, time::Duration};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::time::sleep;

#[cfg(unix)]
pub(crate) mod projection;

use crate::config::TelegramConfig;
use crate::render::render_markdown_to_html;
pub(crate) use crate::render::split_text as projection_parts;
use crate::telegram::{
    BotCommand, Message, SendMessage, TelegramClient, TelegramError, Update, User,
};

pub(crate) trait GatewayIngress {
    async fn next_offset(&self) -> Result<Option<i64>>;

    async fn before_poll(&self, offset: Option<i64>) -> Result<Option<i64>> {
        Ok(offset)
    }

    /// Return the next durable Telegram cursor after accepting this original.
    /// A duplicate may return the same cursor without creating native work.
    async fn accept(&mut self, update: Update) -> Result<Option<i64>>;
}

pub(crate) enum Lifecycle {
    Started,
    Stopped,
    PollConflict,
}

/// A transport observation. Gateway owns its canonical interpretation and row.
#[derive(Deserialize, Serialize)]
pub(crate) enum Delivery {
    Unsent,
    Acknowledged(i64),
    CoolingDown(u64),
    Rejected,
    Unconfirmed,
}

pub(crate) struct Projection<'a> {
    pub client: &'a TelegramClient,
    pub chat: i64,
    pub topic: Option<i64>,
    pub remote: Option<(&'a Path, i64)>,
}

pub(crate) struct ProjectedFile<'a> {
    pub name: &'a str,
    pub bytes: Vec<u8>,
    pub mime: Option<&'a str>,
    pub caption: &'a str,
}

impl Projection<'_> {
    pub(crate) async fn text(
        &self,
        markdown: &str,
        reserve: impl FnOnce() -> Result<bool>,
    ) -> Result<Delivery> {
        if let Some((socket, bot)) = self.remote {
            #[cfg(unix)]
            return projection::send(
                socket,
                self,
                bot,
                projection::Payload::Text {
                    markdown: markdown.into(),
                },
                &[],
                reserve,
            )
            .await;
            #[cfg(not(unix))]
            bail!("External Telegram projection requires Unix");
        }
        let mut reserved = false;
        let result = self
            .client
            .send_message_checked(self.chat, || {
                reserved = reserve()?;
                Ok(reserved.then(|| {
                    (
                        SendMessage::html(self.chat, self.topic, render_markdown_to_html(markdown)),
                        (),
                    )
                }))
            })
            .await
            .map(|result| result.map(|(message, ())| message));
        self.receipt(reserved, result)
    }

    pub(crate) async fn file(
        &self,
        file: ProjectedFile<'_>,
        reserve: impl FnOnce() -> Result<bool>,
    ) -> Result<Delivery> {
        if let Some((socket, bot)) = self.remote {
            #[cfg(unix)]
            return projection::send(
                socket,
                self,
                bot,
                projection::Payload::File {
                    name: file.name.into(),
                    size: u32::try_from(file.bytes.len())?,
                    mime: file.mime.map(Into::into),
                    caption: file.caption.into(),
                },
                &file.bytes,
                reserve,
            )
            .await;
            #[cfg(not(unix))]
            bail!("External Telegram projection requires Unix");
        }
        let field = file_field(file.name);
        let mut reserved = false;
        let result = self
            .client
            .send_file_bytes_checked(
                self.chat,
                self.topic,
                field,
                file.bytes,
                file.name,
                file.mime,
                Some(file.caption),
                || {
                    reserved = reserve()?;
                    Ok(reserved)
                },
            )
            .await;
        self.receipt(reserved, result)
    }

    fn receipt(&self, reserved: bool, result: Result<Option<Message>>) -> Result<Delivery> {
        match result {
            Ok(None) => Ok(Delivery::Unsent),
            Ok(Some(message))
                if message.chat.id == self.chat
                    && message.message_thread_id.unwrap_or(0) == self.topic.unwrap_or(0)
                    && message.message_id > 0 =>
            {
                Ok(Delivery::Acknowledged(message.message_id))
            }
            Ok(Some(_)) => Ok(Delivery::Unconfirmed),
            Err(error) if !reserved => Err(error),
            Err(error) => {
                let telegram = error.downcast_ref::<TelegramError>();
                Ok(match telegram {
                    Some(TelegramError {
                        retry_after: Some(seconds),
                        ..
                    }) => Delivery::CoolingDown(*seconds),
                    Some(response) if response.status.is_client_error() => Delivery::Rejected,
                    _ => Delivery::Unconfirmed,
                })
            }
        }
    }
}

fn file_field(name: &str) -> &'static str {
    let extension = Path::new(name)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "png" | "jpg" | "jpeg" | "webp" => "photo",
        "mp3" | "wav" | "m4a" | "ogg" => "audio",
        "mp4" | "mov" | "webm" => "video",
        _ => "document",
    }
}

pub(crate) fn client(config: &TelegramConfig) -> Result<TelegramClient> {
    TelegramClient::new(config.resolve_token()?, config.api_base.clone())
        .with_reaction_capture(config.capture_message_reactions)
        .with_local_file_root(config.local_file_root.clone())
}

pub(crate) async fn identify(
    client: &TelegramClient,
    shared_backend: bool,
) -> Result<Option<User>> {
    let identity = if shared_backend {
        tokio::time::timeout(Duration::from_secs(5), client.get_me()).await
    } else {
        Ok(client.get_me().await)
    };
    match identity {
        Ok(Ok(identity)) => Ok(Some(identity)),
        _ if shared_backend => Ok(None),
        Ok(Err(error)) => Err(error).context("telegram getMe failed"),
        Err(error) => Err(error).context("telegram getMe timed out"),
    }
}

pub(crate) async fn poll<NoticeFuture: Future<Output = ()> + Send>(
    client: &TelegramClient,
    commands: &[BotCommand],
    timeout_seconds: u32,
    gateway: &mut impl GatewayIngress,
    shutdown: impl Future<Output = ()>,
    notify: impl Fn(Lifecycle) -> NoticeFuture,
) -> Result<()> {
    tokio::pin!(shutdown);
    // Optional Telegram startup must not hold the Gateway writer open after
    // the owner has requested shutdown. User admission still begins below.
    tokio::select! {
        biased;
        _ = &mut shutdown => return Ok(()),
        started = async {
            client.set_my_commands(commands).await.context("failed to register bot commands")?;
            notify(Lifecycle::Started).await;
            Ok::<_, anyhow::Error>(())
        } => started?,
    }
    let mut offset = gateway.next_offset().await?;

    loop {
        offset = tokio::select! {
            _ = &mut shutdown => {
                notify(Lifecycle::Stopped).await;
                return Ok(());
            }
            offset = gateway.before_poll(offset) => offset?,
        };
        tokio::select! {
            _ = &mut shutdown => {
                notify(Lifecycle::Stopped).await;
                return Ok(());
            }
            result = client.get_updates(offset, timeout_seconds) => {
                let delay = match result {
                    Ok(updates) => {
                        for update in updates {
                            match gateway.accept(update).await {
                                Ok(next) => offset = next,
                                // The owner restarted or shed this connection.
                                // Resume from its retained offset, as a new
                                // TeleDaimon process would, instead of exiting.
                                Err(error) if error.is::<OwnerUnavailable>() => {
                                    tracing::warn!("{error:#}");
                                    break;
                                }
                                Err(error) => return Err(error),
                            }
                        }
                        continue;
                    }
                    Err(error) => {
                        let telegram = error.downcast_ref::<TelegramError>();
                        if telegram.is_some_and(|response| response.status == reqwest::StatusCode::CONFLICT) {
                            notify(Lifecycle::PollConflict).await;
                            bail!("telegram getUpdates conflict: another bot instance is already running");
                        }
                        if let Some(retry_after) = telegram.and_then(|response| response.retry_after) {
                            tracing::warn!("telegram asked to back off for {retry_after}s");
                            Duration::from_secs(retry_after)
                        } else {
                            tracing::error!("getUpdates failed: {error:#}");
                            Duration::from_secs(3)
                        }
                    }
                };
                tokio::select! {
                    _ = &mut shutdown => {
                        notify(Lifecycle::Stopped).await;
                        return Ok(());
                    }
                    _ = sleep(delay) => {}
                }
            }
        }
    }
}

pub(crate) const INGRESS_FRAME_LIMIT: u64 = 1_048_832;

/// The owner socket could not complete an admission exchange. The Gateway's
/// retained offset decides what the next poll asks Telegram for again.
#[derive(Debug)]
pub(crate) struct OwnerUnavailable;

impl std::fmt::Display for OwnerUnavailable {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        output.write_str("Gateway owner socket was unavailable; resuming from its retained offset")
    }
}

impl std::error::Error for OwnerUnavailable {}

/// A restarting or saturated owner closed, refused or did not answer the
/// connection. Only operations that are safe to repeat retry on this.
#[cfg(unix)]
fn owner_temporarily_unavailable(error: &anyhow::Error) -> bool {
    use std::io::{Error, ErrorKind};
    error.downcast_ref::<Error>().is_some_and(|io| {
        matches!(
            io.kind(),
            ErrorKind::ConnectionReset
                | ErrorKind::ConnectionRefused
                | ErrorKind::ConnectionAborted
                | ErrorKind::BrokenPipe
                | ErrorKind::UnexpectedEof
                | ErrorKind::NotFound
                | ErrorKind::TimedOut
        )
    }) || error
        .downcast_ref::<tokio::time::error::Elapsed>()
        .is_some()
}

#[cfg(unix)]
const OWNER_RECOVERY: Duration = Duration::from_secs(30);

#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum IngressRequest {
    Ready {
        bot_id: i64,
        identity: Option<User>,
        credential_fingerprint: Option<String>,
    },
    ProjectionReady {
        bot_id: i64,
    },
    Admit {
        bot_id: i64,
        update: Box<Update>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum IngressReply {
    Ready {
        next_offset: Option<i64>,
        menu: Vec<BotCommand>,
        identified: bool,
    },
    Accepted {
        next_offset: Option<i64>,
    },
}

#[cfg(unix)]
struct RemoteGateway<'a> {
    socket: &'a Path,
    identity: User,
    credential_fingerprint: String,
    initial_offset: Option<i64>,
}

#[cfg(unix)]
impl RemoteGateway<'_> {
    async fn request(&self, selected: IngressRequest) -> Result<IngressReply> {
        let reply = crate::control_client::request(
            self.socket,
            serde_json::json!({"telegram_ingress": selected}),
        )
        .await?;
        anyhow::ensure!(
            reply["ok"] == true,
            "Gateway did not acknowledge the selected Telegram ingress operation"
        );
        Ok(serde_json::from_value(reply["result"].clone())?)
    }

    async fn ready(&self, identify: bool) -> Result<IngressReply> {
        self.request(IngressRequest::Ready {
            bot_id: self.identity.id,
            identity: identify.then(|| self.identity.clone()),
            credential_fingerprint: identify.then(|| self.credential_fingerprint.clone()),
        })
        .await
    }

    /// Repeat one idempotent owner observation while the listener is being
    /// replaced or sheds load. Admission is never repeated here.
    async fn repeat_while_unavailable<T, F: Future<Output = Result<T>>>(
        &self,
        operation: impl Fn() -> F,
    ) -> Result<T> {
        let initial = operation().await;
        if !initial.as_ref().is_err_and(owner_temporarily_unavailable) {
            return initial;
        }
        tokio::time::timeout(OWNER_RECOVERY, async {
            loop {
                sleep(Duration::from_secs(1)).await;
                let result = operation().await;
                if !result.as_ref().is_err_and(owner_temporarily_unavailable) {
                    return result;
                }
            }
        })
        .await
        .context("Gateway readiness remained unavailable during owner recovery")?
    }

    /// Readiness, re-identification and projection readiness after an owner
    /// restart. Each step is safe to repeat; the reply carries the owner's
    /// retained offset.
    async fn synchronize(&self) -> Result<Option<i64>> {
        match self.repeat_while_unavailable(|| self.ready(false)).await? {
            IngressReply::Ready {
                identified: true,
                next_offset,
                ..
            } => Ok(next_offset),
            IngressReply::Ready {
                identified: false, ..
            } => {
                let IngressReply::Ready {
                    identified: true, ..
                } = self.repeat_while_unavailable(|| self.ready(true)).await?
                else {
                    bail!("Gateway did not confirm Telegram re-identification");
                };
                self.repeat_while_unavailable(|| self.projection_ready())
                    .await
            }
            _ => bail!("Gateway returned an unexpected Telegram readiness response"),
        }
    }

    async fn projection_ready(&self) -> Result<Option<i64>> {
        match self
            .request(IngressRequest::ProjectionReady {
                bot_id: self.identity.id,
            })
            .await?
        {
            IngressReply::Accepted { next_offset } => Ok(next_offset),
            _ => bail!("Gateway did not acknowledge Telegram projection readiness"),
        }
    }
}

#[cfg(unix)]
impl GatewayIngress for RemoteGateway<'_> {
    async fn next_offset(&self) -> Result<Option<i64>> {
        Ok(self.initial_offset)
    }

    async fn before_poll(&self, _offset: Option<i64>) -> Result<Option<i64>> {
        self.synchronize().await
    }

    async fn accept(&mut self, update: Update) -> Result<Option<i64>> {
        // The owner may have restarted while the Bot API was holding this poll.
        self.synchronize().await?;
        let reply = match self
            .request(IngressRequest::Admit {
                bot_id: self.identity.id,
                update: Box::new(update),
            })
            .await
        {
            // Do not send this admission again. The Gateway journal keeps the
            // offset of what it admitted; the next poll resumes from there.
            Err(error) if owner_temporarily_unavailable(&error) => {
                return Err(error.context(OwnerUnavailable));
            }
            reply => reply?,
        };
        match reply {
            IngressReply::Accepted { next_offset } => Ok(next_offset),
            _ => bail!("Gateway returned an unexpected Telegram ingress response"),
        }
    }
}

#[cfg(unix)]
pub(crate) async fn run_external(config: crate::config::TelegramPollConfig) -> Result<()> {
    anyhow::ensure!(
        config.telegram.enabled && config.telegram.external_polling,
        "External Telegram polling is not selected"
    );
    let socket = &config.session_control.socket_path;
    let client = client(&config.telegram)?;
    let identity = client.get_me().await?;
    let mut gateway = RemoteGateway {
        socket,
        identity,
        credential_fingerprint: client.credential_fingerprint(),
        initial_offset: None,
    };
    let IngressReply::Ready {
        menu,
        identified: true,
        ..
    } = gateway
        .repeat_while_unavailable(|| gateway.ready(true))
        .await?
    else {
        bail!("Gateway returned an unexpected Telegram readiness response");
    };
    let listener = projection::bind(socket).await?;
    gateway.initial_offset = gateway
        .repeat_while_unavailable(|| gateway.projection_ready())
        .await?;
    let bot_id = gateway.identity.id;
    tokio::select! {
        result = projection::serve(listener, client.clone(), bot_id) => result,
        result = poll(
            &client,
            &menu,
            config.poll_timeout_seconds,
            &mut gateway,
            crate::app::shutdown_signal(),
            |_| async {},
        ) => result,
    }
}

#[cfg(not(unix))]
pub(crate) async fn run_external(_config: crate::config::TelegramPollConfig) -> Result<()> {
    bail!("External Telegram polling requires the owner-local Unix socket")
}

#[cfg(all(test, unix))]
mod owner_restart_tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// One owner connection: answer it, or shed it after the request arrived
    /// without reading it, as a restarting or saturated Gateway does.
    enum Owner {
        Reply(Value),
        Shed,
    }

    fn bot() -> User {
        serde_json::from_value(json!({"id":101,"is_bot":true,"first_name":"Fixture"})).unwrap()
    }

    fn ready(identified: bool, next_offset: i64) -> Owner {
        Owner::Reply(json!({"ok":true,"result":{
            "status":"ready","next_offset":next_offset,"menu":[],"identified":identified
        }}))
    }

    fn private_dir() -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    /// Returns the operations it read, in order; a shed connection records "shed".
    async fn serve_owner(
        socket: &Path,
        script: Vec<Owner>,
    ) -> (tokio::task::JoinHandle<()>, Arc<Mutex<Vec<String>>>) {
        let listener = crate::control_client::bind_owner(socket).await.unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let observed = seen.clone();
        let server = tokio::spawn(async move {
            for step in script {
                let (stream, _) = listener.accept().await.unwrap();
                match step {
                    Owner::Shed => {
                        stream.readable().await.unwrap();
                        observed.lock().unwrap().push("shed".into());
                        drop(stream);
                    }
                    Owner::Reply(reply) => {
                        let (read, mut write) = stream.into_split();
                        let mut line = Vec::new();
                        BufReader::new(read)
                            .read_until(b'\n', &mut line)
                            .await
                            .unwrap();
                        let request: Value = serde_json::from_slice(&line).unwrap();
                        let ingress = &request["telegram_ingress"];
                        let operation = ingress["operation"].as_str().unwrap().to_string();
                        let identify = if ingress["identity"].is_object() {
                            "+identity"
                        } else {
                            ""
                        };
                        observed
                            .lock()
                            .unwrap()
                            .push(format!("{operation}{identify}"));
                        let mut bytes = serde_json::to_vec(&reply).unwrap();
                        bytes.push(b'\n');
                        write.write_all(&bytes).await.unwrap();
                    }
                }
            }
            // Any further connection would be an unexpected repeat.
            if let Ok(Ok((_stream, _))) =
                tokio::time::timeout(Duration::from_millis(1500), listener.accept()).await
            {
                observed.lock().unwrap().push("unexpected".into());
            }
        });
        (server, seen)
    }

    #[tokio::test]
    async fn reidentification_after_an_owner_restart_survives_shed_connections() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let (server, seen) = serve_owner(
            &socket,
            vec![
                ready(false, 7),
                Owner::Shed,
                ready(true, 7),
                Owner::Shed,
                Owner::Reply(json!({"ok":true,"result":{"status":"accepted","next_offset":8}})),
            ],
        )
        .await;
        let gateway = RemoteGateway {
            socket: &socket,
            identity: bot(),
            credential_fingerprint: "a".repeat(64),
            initial_offset: None,
        };
        assert_eq!(gateway.before_poll(Some(3)).await.unwrap(), Some(8));
        server.await.unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "ready",
                "shed",
                "ready+identity",
                "shed",
                "projection_ready"
            ]
        );
    }

    #[tokio::test]
    async fn a_shed_admission_is_not_sent_again() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let (server, seen) = serve_owner(&socket, vec![ready(true, 41), Owner::Shed]).await;
        let mut gateway = RemoteGateway {
            socket: &socket,
            identity: bot(),
            credential_fingerprint: "a".repeat(64),
            initial_offset: None,
        };
        let update: Update = serde_json::from_value(json!({"update_id":41})).unwrap();
        let error = gateway.accept(update).await.unwrap_err();
        assert!(error.is::<OwnerUnavailable>(), "{error:#}");
        server.await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ready", "shed"]);
    }

    /// Polling continues from the owner's retained offset after an admission
    /// the owner could not complete, instead of ending the process.
    #[tokio::test]
    async fn polling_resumes_from_the_owner_offset_after_an_unavailable_admission() {
        struct Gateway {
            accepted: Vec<i64>,
            stop: Option<tokio::sync::oneshot::Sender<()>>,
        }
        impl GatewayIngress for Gateway {
            async fn next_offset(&self) -> Result<Option<i64>> {
                Ok(Some(41))
            }
            async fn before_poll(&self, _offset: Option<i64>) -> Result<Option<i64>> {
                Ok(Some(41))
            }
            async fn accept(&mut self, update: Update) -> Result<Option<i64>> {
                self.accepted.push(update.update_id);
                if self.accepted.len() == 1 {
                    return Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset))
                        .context(OwnerUnavailable);
                }
                if let Some(stop) = self.stop.take() {
                    let _ = stop.send(());
                }
                Ok(Some(42))
            }
        }
        let (api, server) = crate::telegram::tests::serve_api(vec![
            (200, json!({"ok":true,"result":true})),
            (200, json!({"ok":true,"result":[{"update_id":41}]})),
            (200, json!({"ok":true,"result":[{"update_id":41}]})),
        ]);
        let client = TelegramClient::new("synthetic-token".into(), api);
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let mut gateway = Gateway {
            accepted: Vec::new(),
            stop: Some(stop),
        };
        poll(
            &client,
            &[],
            0,
            &mut gateway,
            async {
                let _ = stopped.await;
            },
            |_| async {},
        )
        .await
        .unwrap();
        assert_eq!(gateway.accepted, [41, 41]);
        let requests = server.join().unwrap();
        for request in &requests[1..] {
            assert!(request.0.contains("/getUpdates "));
            assert_eq!(request.1["offset"], json!(41));
        }
    }
}
