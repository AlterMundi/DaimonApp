//! Telegram transport. The Gateway acknowledges admission before TeleDaimon
//! advances the polling cursor.
use std::{future::Future, path::Path, time::Duration};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::time::sleep;

#[cfg(unix)]
pub(crate) mod delivery;
#[cfg(unix)]
pub(crate) mod projection;
#[cfg(unix)]
mod watch;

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
            .send_message_checked(self.chat, self.topic, || {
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

/// The pause before asking Telegram again after a failed `getUpdates` or an
/// update the Gateway did not admit.
const POLL_RETRY: Duration = Duration::from_secs(3);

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
                        let mut refused = false;
                        for update in updates {
                            let id = update.update_id;
                            match gateway.accept(update).await {
                                Ok(next) => offset = next,
                                // The owner restarted or shed this connection.
                                // Resume from its retained offset, as a new
                                // TeleDaimon process would, instead of exiting.
                                Err(error) if error.is::<OwnerUnavailable>() => {
                                    tracing::warn!("{error:#}");
                                    break;
                                }
                                // Not kept (a full disk, a store fault): the
                                // cursor stays before it, so Telegram hands it
                                // again. Ending here would leave the Gateway
                                // alive and deaf (#1943).
                                Err(error) => {
                                    tracing::error!(
                                        "Telegram update {id} was not admitted; asking for it again in {}s: {error:#}",
                                        POLL_RETRY.as_secs()
                                    );
                                    refused = true;
                                    break;
                                }
                            }
                        }
                        if !refused {
                            continue;
                        }
                        POLL_RETRY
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
                            POLL_RETRY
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

/// The client API whose operation vocabulary TeleDaimon can speak over the
/// owner socket. It is the same schema served over HTTP under /api/gateway/v1.
pub(crate) const GATEWAY_CLIENT_API: &str = "daimon.gateway-client/v1";

/// The one v1 operation this binding serves over the owner socket.
pub(crate) const ORIGINAL_SUBMIT: &str = "original.submit";

/// The canonical identity of a Telegram original in the Gateway: the
/// `telegram:` prefix followed by the Bot API `update_id` in decimal without
/// leading zeros. The ingress journal keys the original by that update ID, and
/// the conversation input readers (`input trace`, `input telegram-list`)
/// already name the same original `telegram:<update_id>`.
pub(crate) fn telegram_original_id(update_id: i64) -> String {
    format!("telegram:{update_id}")
}

// Both enums reject unknown fields, and so did every earlier release.
// Negotiation therefore never shows either strict peer a field it does not
// know: a Gateway adds `gateway_client` to its Ready reply only when the Ready
// request advertised v1, and TeleDaimon stops advertising after a Gateway
// refuses the advertisement (see `RemoteGateway::ready`).
#[derive(Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum IngressRequest {
    Ready {
        bot_id: i64,
        identity: Option<User>,
        credential_fingerprint: Option<String>,
        /// The client API this TeleDaimon can speak (`GATEWAY_CLIENT_API`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gateway_client: Option<String>,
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
        /// Present only in answer to a Ready request that advertised v1.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gateway_client: Option<GatewayClientOffer>,
    },
    Accepted {
        next_offset: Option<i64>,
    },
}

/// The Gateway's announcement of the v1 operations it serves on the owner socket.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct GatewayClientOffer {
    pub api: String,
    pub operations: Vec<String>,
}

impl GatewayClientOffer {
    pub(crate) fn current() -> Self {
        Self {
            api: GATEWAY_CLIENT_API.into(),
            operations: vec![ORIGINAL_SUBMIT.into()],
        }
    }

    fn serves_original_submit(&self) -> bool {
        self.api == GATEWAY_CLIENT_API && self.operations.iter().any(|op| op == ORIGINAL_SUBMIT)
    }
}

/// A v1 `original.submit` frame sent as `{"gateway_client": <frame>}` on the
/// owner socket. It carries the same Bot API update a legacy Admit carries.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GatewayClientRequest {
    pub api: String,
    pub operation: String,
    pub bot_id: i64,
    pub original: TelegramOriginal,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TelegramOriginal {
    pub transport: String,
    /// `telegram_original_id(update.update_id)`.
    pub id: String,
    pub update: Box<Update>,
}

/// The v1 receipt for one submitted original. `admission` is the journal's
/// outcome; native acceptance, completion and delivery are later, separate facts.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct OriginalReceipt {
    pub original: String,
    pub transport: String,
    pub admission: String,
}

/// The bare v1 answer to a `gateway_client` frame: a receipt with the durable
/// cursor, or a typed refusal that admitted nothing.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct GatewayClientReply {
    pub schema: String,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<OriginalReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl GatewayClientReply {
    pub(crate) fn receipt(receipt: OriginalReceipt, next_offset: Option<i64>) -> Self {
        Self {
            schema: GATEWAY_CLIENT_API.into(),
            ok: true,
            receipt: Some(receipt),
            next_offset,
            reason: None,
            detail: None,
        }
    }

    pub(crate) fn refusal(reason: &str, detail: Option<String>) -> Self {
        Self {
            schema: GATEWAY_CLIENT_API.into(),
            ok: false,
            receipt: None,
            next_offset: None,
            reason: Some(reason.into()),
            detail,
        }
    }
}

/// The exact refusal every Gateway release returns for a `telegram_ingress`
/// request it cannot parse, including a Ready with a field it does not know.
#[cfg(unix)]
pub(crate) const UNPARSED_INGRESS: &str = "Invalid Telegram ingress request";

/// The Gateway answered an owner-socket request with `ok: false`.
#[derive(Debug)]
struct GatewayRefused(String);

impl std::fmt::Display for GatewayRefused {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            output,
            "Gateway did not acknowledge the selected Telegram ingress operation: {}",
            self.0
        )
    }
}

impl std::error::Error for GatewayRefused {}

#[cfg(unix)]
struct RemoteGateway<'a> {
    socket: &'a Path,
    identity: User,
    credential_fingerprint: String,
    initial_offset: Option<i64>,
    /// The current Gateway refused the v1 advertisement (a previous release):
    /// send plain Ready requests until that Gateway is replaced.
    strict_peer: std::sync::atomic::AtomicBool,
    /// The latest Ready reply announced v1 `original.submit`.
    submit_v1: std::sync::atomic::AtomicBool,
    round: watch::Round,
}

#[cfg(unix)]
impl<'a> RemoteGateway<'a> {
    fn new(socket: &'a Path, identity: User, credential_fingerprint: String) -> Self {
        Self {
            socket,
            identity,
            credential_fingerprint,
            initial_offset: None,
            strict_peer: Default::default(),
            submit_v1: Default::default(),
            round: watch::Round::new(),
        }
    }

    async fn request(&self, selected: IngressRequest) -> Result<IngressReply> {
        let reply = crate::control_client::request(
            self.socket,
            serde_json::json!({"telegram_ingress": selected}),
        )
        .await?;
        if reply["ok"] != true {
            return Err(GatewayRefused(reply["error"].as_str().unwrap_or_default().into()).into());
        }
        Ok(serde_json::from_value(reply["result"].clone())?)
    }

    /// Readiness, advertising v1 unless this Gateway already refused it. A
    /// previous Gateway release rejects the unknown field before acting on the
    /// request, so the same readiness is then asked again without it; that
    /// repeat is safe because readiness admits nothing.
    async fn ready(&self, identify: bool) -> Result<IngressReply> {
        use std::sync::atomic::Ordering::SeqCst;
        let request = |advertise: bool| IngressRequest::Ready {
            bot_id: self.identity.id,
            identity: identify.then(|| self.identity.clone()),
            credential_fingerprint: identify.then(|| self.credential_fingerprint.clone()),
            gateway_client: advertise.then(|| GATEWAY_CLIENT_API.into()),
        };
        let advertise = !self.strict_peer.load(SeqCst);
        let reply = match self.request(request(advertise)).await {
            Err(error)
                if advertise
                    && error
                        .downcast_ref::<GatewayRefused>()
                        .is_some_and(|refused| refused.0 == UNPARSED_INGRESS) =>
            {
                self.strict_peer.store(true, SeqCst);
                self.request(request(false)).await
            }
            reply => reply,
        };
        if let Ok(IngressReply::Ready { gateway_client, .. }) = &reply {
            self.submit_v1.store(
                gateway_client
                    .as_ref()
                    .is_some_and(GatewayClientOffer::serves_original_submit),
                SeqCst,
            );
        } else {
            // Any later admission must follow a fresh announcement.
            self.submit_v1.store(false, SeqCst);
        }
        reply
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
                // A new Gateway process: probe its client API again.
                self.strict_peer
                    .store(false, std::sync::atomic::Ordering::SeqCst);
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

    /// Submit one Telegram original as a v1 `original.submit`. A lost answer
    /// is not resent in either form; the Gateway's retained offset decides
    /// what the next poll asks for, exactly as for a legacy Admit.
    async fn submit(&self, update: Update) -> Result<Option<i64>> {
        let id = telegram_original_id(update.update_id);
        let frame = GatewayClientRequest {
            api: GATEWAY_CLIENT_API.into(),
            operation: ORIGINAL_SUBMIT.into(),
            bot_id: self.identity.id,
            original: TelegramOriginal {
                transport: "telegram".into(),
                id: id.clone(),
                update: Box::new(update),
            },
        };
        let reply = match crate::control_client::request(
            self.socket,
            serde_json::json!({ "gateway_client": frame }),
        )
        .await
        {
            Err(error) if owner_temporarily_unavailable(&error) => {
                return Err(error.context(OwnerUnavailable));
            }
            reply => reply?,
        };
        anyhow::ensure!(
            reply["schema"] == GATEWAY_CLIENT_API,
            "Gateway did not answer the Telegram original with a v1 receipt"
        );
        let reply: GatewayClientReply = serde_json::from_value(reply)?;
        if !reply.ok {
            bail!(
                "Gateway refused the Telegram original: {}",
                reply.reason.as_deref().unwrap_or("unspecified")
            );
        }
        let receipt = reply.receipt.context("Gateway omitted the v1 receipt")?;
        anyhow::ensure!(
            receipt.original == id && receipt.transport == "telegram",
            "Gateway receipt names a different original"
        );
        Ok(reply.next_offset)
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
        self.round.again();
        self.synchronize().await
    }

    async fn accept(&mut self, update: Update) -> Result<Option<i64>> {
        // The owner may have restarted while the Bot API was holding this poll.
        self.synchronize().await?;
        // One form per update: v1 only when the readiness just read announced
        // it, the legacy Admit otherwise. Neither form is ever sent twice.
        if self.submit_v1.load(std::sync::atomic::Ordering::SeqCst) {
            return self.submit(update).await;
        }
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
    let gateway = watch::Gateway {
        socket,
        client: &client,
        person: config.session_control.human_id,
        language: config.telegram.human_request_language,
    };
    // From the start: this process ends and begins again while the Gateway is
    // away.
    tokio::select! {
        never = gateway.watch() => match never {},
        result = serve_telegram(&config, &client) => result,
    }
}

#[cfg(unix)]
async fn serve_telegram(
    config: &crate::config::TelegramPollConfig,
    client: &TelegramClient,
) -> Result<()> {
    let socket = &config.session_control.socket_path;
    let identity = client.get_me().await?;
    let mut gateway = RemoteGateway::new(socket, identity, client.credential_fingerprint());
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
    let mut deliveries = delivery::Receiver::new(socket, client);
    let result = tokio::select! {
        result = projection::serve(listener, client.clone(), bot_id) => result,
        never = watch::keep([gateway.round.clone(), deliveries.round()]) => match never {},
        never = deliveries.run() => match never {},
        result = poll(
            client,
            &menu,
            config.poll_timeout_seconds,
            &mut gateway,
            crate::app::shutdown_signal(),
            |_| async {},
        ) => result,
    };
    deliveries.finish().await;
    result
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
                        let seen = if let Some(frame) = request.get("gateway_client") {
                            assert_eq!(frame["api"], GATEWAY_CLIENT_API);
                            assert_eq!(
                                frame["original"]["id"],
                                format!("telegram:{}", frame["original"]["update"]["update_id"])
                            );
                            frame["operation"].as_str().unwrap().to_string()
                        } else {
                            let ingress = &request["telegram_ingress"];
                            let operation = ingress["operation"].as_str().unwrap();
                            let identify = if ingress["identity"].is_object() {
                                "+identity"
                            } else {
                                ""
                            };
                            let advertised = match &ingress["gateway_client"] {
                                Value::Null => "",
                                value => {
                                    assert_eq!(value, GATEWAY_CLIENT_API);
                                    "+v1"
                                }
                            };
                            format!("{operation}{identify}{advertised}")
                        };
                        observed.lock().unwrap().push(seen);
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
        let gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        assert_eq!(gateway.before_poll(Some(3)).await.unwrap(), Some(8));
        server.await.unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "ready+v1",
                "shed",
                "ready+identity+v1",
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
        let mut gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        let update: Update = serde_json::from_value(json!({"update_id":41})).unwrap();
        let error = gateway.accept(update).await.unwrap_err();
        assert!(error.is::<OwnerUnavailable>(), "{error:#}");
        server.await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ready+v1", "shed"]);
    }

    fn ready_v1(next_offset: i64) -> Owner {
        Owner::Reply(json!({"ok":true,"result":{
            "status":"ready","next_offset":next_offset,"menu":[],"identified":true,
            "gateway_client":{"api":GATEWAY_CLIENT_API,"operations":["original.submit"]}
        }}))
    }

    fn update(id: i64) -> Update {
        serde_json::from_value(json!({"update_id":id})).unwrap()
    }

    /// New TeleDaimon, new Gateway: the announced v1 operation carries the update.
    #[tokio::test]
    async fn an_announcing_gateway_receives_v1_original_submit() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let (server, seen) = serve_owner(
            &socket,
            vec![
                ready_v1(41),
                Owner::Reply(json!({"schema":GATEWAY_CLIENT_API,"ok":true,
                    "receipt":{"original":"telegram:41","transport":"telegram","admission":"admitted"},
                    "next_offset":42})),
                ready_v1(42),
                Owner::Reply(json!({"schema":GATEWAY_CLIENT_API,"ok":true,
                    "receipt":{"original":"telegram:41","transport":"telegram","admission":"duplicate"},
                    "next_offset":42})),
            ],
        )
        .await;
        let mut gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        assert_eq!(gateway.accept(update(41)).await.unwrap(), Some(42));
        // A redelivery is answered from the journal with the same cursor.
        assert_eq!(gateway.accept(update(41)).await.unwrap(), Some(42));
        server.await.unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            ["ready+v1", "original.submit", "ready+v1", "original.submit"]
        );
    }

    /// New TeleDaimon, previous Gateway: the previous release refuses the
    /// advertisement before acting, readiness is asked again without it, and
    /// the update is sent only as a legacy Admit. The refusal is remembered.
    #[tokio::test]
    async fn a_previous_gateway_receives_only_legacy_admit() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let refused = || Owner::Reply(json!({"ok":false,"error":UNPARSED_INGRESS}));
        let accepted = |offset| {
            Owner::Reply(json!({"ok":true,"result":{"status":"accepted","next_offset":offset}}))
        };
        let (server, seen) = serve_owner(
            &socket,
            vec![
                refused(),
                ready(true, 41),
                accepted(42),
                ready(true, 42),
                accepted(43),
            ],
        )
        .await;
        let mut gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        assert_eq!(gateway.accept(update(41)).await.unwrap(), Some(42));
        assert_eq!(gateway.accept(update(42)).await.unwrap(), Some(43));
        server.await.unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            ["ready+v1", "ready", "admit", "ready", "admit"]
        );
    }

    /// A Gateway rolled back to the previous release during the run: the new
    /// process refuses the advertisement, and the next original is an Admit.
    #[tokio::test]
    async fn a_gateway_rollback_during_the_run_switches_to_legacy_admit() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let refused = || Owner::Reply(json!({"ok":false,"error":UNPARSED_INGRESS}));
        let accepted = |offset| {
            Owner::Reply(json!({"ok":true,"result":{"status":"accepted","next_offset":offset}}))
        };
        let (server, seen) = serve_owner(
            &socket,
            vec![
                ready_v1(41),
                Owner::Reply(json!({"schema":GATEWAY_CLIENT_API,"ok":true,
                    "receipt":{"original":"telegram:41","transport":"telegram","admission":"admitted"},
                    "next_offset":42})),
                refused(),
                ready(false, 42),
                refused(),
                ready(true, 42),
                accepted(42),
                accepted(43),
            ],
        )
        .await;
        let mut gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        assert_eq!(gateway.accept(update(41)).await.unwrap(), Some(42));
        assert_eq!(gateway.accept(update(42)).await.unwrap(), Some(43));
        server.await.unwrap();
        assert_eq!(
            *seen.lock().unwrap(),
            [
                "ready+v1",
                "original.submit",
                "ready+v1",
                "ready",
                "ready+identity+v1",
                "ready+identity",
                "projection_ready",
                "admit"
            ]
        );
    }

    /// A Gateway that answers readiness without the offer keeps the legacy form.
    #[tokio::test]
    async fn readiness_without_an_offer_keeps_legacy_admit() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let (server, seen) = serve_owner(
            &socket,
            vec![
                ready(true, 41),
                Owner::Reply(json!({"ok":true,"result":{"status":"accepted","next_offset":42}})),
            ],
        )
        .await;
        let mut gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        assert_eq!(gateway.accept(update(41)).await.unwrap(), Some(42));
        server.await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ready+v1", "admit"]);
    }

    /// A typed refusal ends the run; nothing is sent again in either form.
    #[tokio::test]
    async fn a_refused_v1_original_is_not_sent_again() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let (server, seen) = serve_owner(
            &socket,
            vec![
                ready_v1(41),
                Owner::Reply(
                    json!({"schema":GATEWAY_CLIENT_API,"ok":false,"reason":"not_identified"}),
                ),
            ],
        )
        .await;
        let mut gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        let error = gateway.accept(update(41)).await.unwrap_err();
        assert!(error.to_string().contains("not_identified"), "{error:#}");
        assert!(!error.is::<OwnerUnavailable>());
        server.await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ready+v1", "original.submit"]);
    }

    /// A Gateway replaced by a previous release between readiness and
    /// submission answers without the v1 schema; that also ends the run.
    #[tokio::test]
    async fn a_non_v1_answer_to_original_submit_ends_the_run() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let (server, seen) = serve_owner(
            &socket,
            vec![
                ready_v1(41),
                Owner::Reply(json!({"ok":false,"error":"Usage: /stop all"})),
            ],
        )
        .await;
        let mut gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        let error = gateway.accept(update(41)).await.unwrap_err();
        assert!(error.to_string().contains("v1 receipt"), "{error:#}");
        server.await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ready+v1", "original.submit"]);
    }

    #[tokio::test]
    async fn a_shed_v1_original_is_not_sent_again() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let (server, seen) = serve_owner(&socket, vec![ready_v1(41), Owner::Shed]).await;
        let mut gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        let error = gateway.accept(update(41)).await.unwrap_err();
        assert!(error.is::<OwnerUnavailable>(), "{error:#}");
        server.await.unwrap();
        assert_eq!(*seen.lock().unwrap(), ["ready+v1", "shed"]);
    }

    /// A receipt for another original is not taken as this one's cursor.
    #[tokio::test]
    async fn a_receipt_for_another_original_is_refused() {
        let root = private_dir();
        let socket = root.path().join("control.sock");
        let (server, _) = serve_owner(
            &socket,
            vec![
                ready_v1(41),
                Owner::Reply(json!({"schema":GATEWAY_CLIENT_API,"ok":true,
                    "receipt":{"original":"telegram:40","transport":"telegram","admission":"admitted"},
                    "next_offset":42})),
            ],
        )
        .await;
        let mut gateway = RemoteGateway::new(&socket, bot(), "a".repeat(64));
        assert!(gateway.accept(update(41)).await.is_err());
        server.await.unwrap();
    }

    /// Refuses its first admission with `refusal`, then admits and stops.
    struct RefusesOnce {
        refusal: Option<anyhow::Error>,
        accepted: Vec<i64>,
        stop: Option<tokio::sync::oneshot::Sender<()>>,
    }

    impl GatewayIngress for RefusesOnce {
        async fn next_offset(&self) -> Result<Option<i64>> {
            Ok(Some(41))
        }
        async fn accept(&mut self, update: Update) -> Result<Option<i64>> {
            self.accepted.push(update.update_id);
            if let Some(refusal) = self.refusal.take() {
                return Err(refusal);
            }
            if let Some(stop) = self.stop.take() {
                let _ = stop.send(());
            }
            Ok(Some(42))
        }
    }

    /// The update is handed twice, both times asked from the retained offset.
    /// Returns the time between the refusal and the end.
    async fn asked_again_after(refusal: anyhow::Error) -> Duration {
        let (api, server) = crate::telegram::tests::serve_api(vec![
            (200, json!({"ok":true,"result":true})),
            (200, json!({"ok":true,"result":[{"update_id":41}]})),
            (200, json!({"ok":true,"result":[{"update_id":41}]})),
        ]);
        let client = TelegramClient::new("synthetic-token".into(), api);
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let mut gateway = RefusesOnce {
            refusal: Some(refusal),
            accepted: Vec::new(),
            stop: Some(stop),
        };
        let started = std::time::Instant::now();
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
        started.elapsed()
    }

    /// Polling continues from the owner's retained offset after an admission
    /// the owner could not complete, instead of ending the process.
    #[tokio::test]
    async fn polling_resumes_from_the_owner_offset_after_an_unavailable_admission() {
        let shed = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::ConnectionReset))
            .context(OwnerUnavailable);
        asked_again_after(shed).await;
    }

    /// An update that could not be kept is asked for again, after a pause:
    /// polling neither ends nor spins (#1943).
    #[tokio::test]
    async fn polling_asks_again_after_a_pause_for_an_update_that_was_refused() {
        let took = asked_again_after(anyhow::anyhow!("the store takes nothing")).await;
        assert!(took >= POLL_RETRY, "{took:?}");
    }
}

/// The Ready and Admit wire types exactly as the previous release defined
/// them, to qualify each mix of previous and current peers by their bytes.
#[cfg(test)]
pub(crate) mod previous_release_wire {
    use crate::telegram::{BotCommand, Update, User};
    use serde::{Deserialize, Serialize};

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
}

#[cfg(test)]
mod negotiation_wire_tests {
    use super::previous_release_wire as previous;
    use super::*;
    use serde_json::json;

    fn advertised_ready() -> serde_json::Value {
        serde_json::to_value(IngressRequest::Ready {
            bot_id: 101,
            identity: None,
            credential_fingerprint: None,
            gateway_client: Some(GATEWAY_CLIENT_API.into()),
        })
        .unwrap()
    }

    /// The previous Gateway is strict: it refuses the advertisement, which is
    /// why TeleDaimon falls back on that refusal. The fallback bytes are the
    /// previous release's own Ready.
    #[test]
    fn a_previous_gateway_refuses_the_advertisement_and_accepts_the_fallback() {
        assert!(serde_json::from_value::<previous::IngressRequest>(advertised_ready()).is_err());
        let fallback = serde_json::to_value(IngressRequest::Ready {
            bot_id: 101,
            identity: None,
            credential_fingerprint: None,
            gateway_client: None,
        })
        .unwrap();
        assert_eq!(
            fallback,
            json!({"operation":"ready","bot_id":101,"identity":null,"credential_fingerprint":null})
        );
        assert!(serde_json::from_value::<previous::IngressRequest>(fallback).is_ok());
    }

    /// The previous TeleDaimon is strict too: it refuses a reply carrying the
    /// offer, so a Gateway sends the offer only to an advertising TeleDaimon.
    #[test]
    fn a_previous_teledaimon_reads_only_replies_without_the_offer() {
        let reply = |offer: Option<GatewayClientOffer>| {
            serde_json::to_value(IngressReply::Ready {
                next_offset: Some(7),
                menu: vec![],
                identified: true,
                gateway_client: offer,
            })
            .unwrap()
        };
        assert!(serde_json::from_value::<previous::IngressReply>(reply(None)).is_ok());
        assert!(
            serde_json::from_value::<previous::IngressReply>(reply(Some(
                GatewayClientOffer::current()
            )))
            .is_err()
        );
    }

    /// The current types read every previous peer's bytes unchanged.
    #[test]
    fn current_peers_read_previous_peer_bytes() {
        let old_ready = serde_json::to_value(previous::IngressRequest::Ready {
            bot_id: 101,
            identity: None,
            credential_fingerprint: None,
        })
        .unwrap();
        let IngressRequest::Ready { gateway_client, .. } =
            serde_json::from_value(old_ready).unwrap()
        else {
            panic!("expected Ready");
        };
        assert_eq!(gateway_client, None);
        let old_reply = serde_json::to_value(previous::IngressReply::Ready {
            next_offset: Some(7),
            menu: vec![],
            identified: true,
        })
        .unwrap();
        let IngressReply::Ready { gateway_client, .. } = serde_json::from_value(old_reply).unwrap()
        else {
            panic!("expected Ready");
        };
        assert_eq!(gateway_client, None);
        // Previous peers keep their Admit and Accepted bytes.
        let admit = json!({"operation":"admit","bot_id":101,"update":{"update_id":41}});
        assert!(serde_json::from_value::<IngressRequest>(admit.clone()).is_ok());
        assert!(serde_json::from_value::<previous::IngressRequest>(admit).is_ok());
    }

    /// A later Gateway may add operations or fields to its offer.
    #[test]
    fn the_offer_tolerates_additions_and_requires_original_submit() {
        let offer: GatewayClientOffer = serde_json::from_value(json!({
            "api":GATEWAY_CLIENT_API,"operations":["original.receipt","original.submit"],"later":1
        }))
        .unwrap();
        assert!(offer.serves_original_submit());
        let other: GatewayClientOffer = serde_json::from_value(
            json!({"api":"daimon.gateway-client/v2","operations":["original.submit"]}),
        )
        .unwrap();
        assert!(!other.serves_original_submit());
        let without: GatewayClientOffer = serde_json::from_value(
            json!({"api":GATEWAY_CLIENT_API,"operations":["original.receipt"]}),
        )
        .unwrap();
        assert!(!without.serves_original_submit());
    }

    #[test]
    fn telegram_original_ids_name_the_update_id_in_decimal() {
        assert_eq!(telegram_original_id(0), "telegram:0");
        assert_eq!(telegram_original_id(41), "telegram:41");
        assert_eq!(
            telegram_original_id(i64::MAX - 1),
            "telegram:9223372036854775806"
        );
    }

    #[test]
    fn the_v1_submit_frame_has_the_documented_shape() {
        let frame = GatewayClientRequest {
            api: GATEWAY_CLIENT_API.into(),
            operation: ORIGINAL_SUBMIT.into(),
            bot_id: 101,
            original: TelegramOriginal {
                transport: "telegram".into(),
                id: telegram_original_id(41),
                update: Box::new(serde_json::from_value(json!({"update_id":41})).unwrap()),
            },
        };
        let value = serde_json::to_value(frame).unwrap();
        assert_eq!(value["api"], "daimon.gateway-client/v1");
        assert_eq!(value["operation"], "original.submit");
        assert_eq!(value["original"]["transport"], "telegram");
        assert_eq!(value["original"]["id"], "telegram:41");
        assert_eq!(value["original"]["update"]["update_id"], 41);
        let receipt = serde_json::to_value(GatewayClientReply::receipt(
            OriginalReceipt {
                original: "telegram:41".into(),
                transport: "telegram".into(),
                admission: "admitted".into(),
            },
            Some(42),
        ))
        .unwrap();
        assert_eq!(
            receipt,
            json!({"schema":"daimon.gateway-client/v1","ok":true,"receipt":{
                "original":"telegram:41","transport":"telegram","admission":"admitted"},"next_offset":42})
        );
        assert_eq!(
            serde_json::to_value(GatewayClientReply::refusal("unsupported_api", None)).unwrap(),
            json!({"schema":"daimon.gateway-client/v1","ok":false,"reason":"unsupported_api"})
        );
    }
}
