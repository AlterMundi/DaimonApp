use std::{
    collections::HashMap,
    error::Error,
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use reqwest::StatusCode;
use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::sync::Mutex;
use tokio::time::sleep;

#[derive(Clone)]
pub struct TelegramClient {
    enabled: bool,
    #[cfg(unix)]
    direct_relay: Option<(std::path::PathBuf, i64)>,
    http: reqwest::Client,
    token: String,
    api_base: String,
    outbound: Arc<OutboundRateLimiter>,
    local_file_root: Option<std::path::PathBuf>,
    capture_message_reactions: bool,
    publication_guard: Option<Arc<dyn Fn() -> Result<bool> + Send + Sync>>,
}

#[derive(Debug)]
pub(crate) struct AttachmentTooLarge;

impl fmt::Display for AttachmentTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Telegram attachment exceeds transfer limit")
    }
}
impl Error for AttachmentTooLarge {}

#[derive(Debug)]
pub struct PublicationRetired;
impl fmt::Display for PublicationRetired {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("presentation moved to canonical conversation before publication")
    }
}
impl Error for PublicationRetired {}

/// The Bot API request never left this host: the connection to Telegram
/// could not be opened, so no part of the request was written. Unlike a
/// lost response, this proves the operation was not performed.
#[derive(Debug)]
pub struct NotSubmitted;
impl fmt::Display for NotSubmitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Telegram request was not submitted (no connection)")
    }
}
impl Error for NotSubmitted {}

#[cfg(unix)]
pub(crate) fn open_local_file(
    root: &std::path::Path,
    path: &std::path::Path,
    directory: bool,
) -> Result<std::fs::File> {
    use std::os::unix::{
        ffi::OsStrExt,
        io::{AsRawFd, FromRawFd},
    };
    use std::path::Component;
    if !root.is_absolute()
        || root == std::path::Path::new("/")
        || !path.is_absolute()
        || !path.starts_with(root)
        || root
            .components()
            .chain(path.components())
            .any(|part| !matches!(part, Component::RootDir | Component::Normal(_)))
        || path
            .as_os_str()
            .as_bytes()
            .split(|byte| *byte == b'/')
            .skip(1)
            .any(|part| part.is_empty() || part == b"." || part == b"..")
    {
        bail!("unsupported Telegram file path outside trusted storage");
    }
    let parts: Vec<_> = path
        .components()
        .filter_map(|part| match part {
            Component::Normal(value) => Some(value),
            _ => None,
        })
        .collect();
    let mut current = std::fs::File::open("/")?;
    for (index, part) in parts.iter().enumerate() {
        let name =
            std::ffi::CString::new(part.as_bytes()).context("invalid local file component")?;
        let is_directory = index + 1 < parts.len() || directory;
        let flags = libc::O_RDONLY
            | libc::O_CLOEXEC
            | libc::O_NOFOLLOW
            | libc::O_NONBLOCK
            | if is_directory { libc::O_DIRECTORY } else { 0 };
        // Each open is anchored to the preceding directory descriptor, not a mutable pathname.
        let fd = unsafe { libc::openat(current.as_raw_fd(), name.as_ptr(), flags) };
        if fd < 0 {
            bail!("local Telegram storage path could not be opened safely");
        }
        current = unsafe { std::fs::File::from_raw_fd(fd) };
    }
    if !directory && !current.metadata()?.is_file() {
        bail!("local Telegram attachment is not a regular file");
    }
    Ok(current)
}

#[cfg(not(unix))]
pub(crate) fn open_local_file(
    _: &std::path::Path,
    _: &std::path::Path,
    _: bool,
) -> Result<std::fs::File> {
    bail!("trusted local Telegram storage requires a Unix host")
}

const TELEGRAM_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const TELEGRAM_GET_UPDATES_GRACE: Duration = Duration::from_secs(15);
pub(crate) const TELEGRAM_DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const TELEGRAM_UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);
pub const TELEGRAM_GROUP_OUTBOUND_INTERVAL_MS: u64 = 3_500;
pub const TELEGRAM_PRIVATE_OUTBOUND_INTERVAL_MS: u64 = 1_000;
const TELEGRAM_GLOBAL_OUTBOUND_INTERVAL_MS: u64 = 40;

tokio::task_local! {
    /// Set while a command given in the app runs: what would be sent as a
    /// message is kept for the app instead.
    static ANSWERS: Arc<std::sync::Mutex<Vec<String>>>;
}

/// Runs a command's handler and returns, in plain text, the messages it would
/// have sent, which were not.
pub(crate) async fn answers_of<F: Future>(handler: F) -> (F::Output, Vec<String>) {
    let kept = Arc::default();
    let output = ANSWERS.scope(Arc::clone(&kept), handler).await;
    let answers = kept
        .lock()
        .map(|mut kept| std::mem::take(&mut *kept))
        .unwrap_or_default();
    (output, answers)
}

impl TelegramClient {
    /// A scoped presentation client rechecks after cooldown/file reads, directly
    /// before each HTTP attempt. It shares transport limits with the base client.
    pub fn with_publication_guard(
        mut self,
        guard: impl Fn() -> Result<bool> + Send + Sync + 'static,
    ) -> Self {
        self.publication_guard = Some(Arc::new(guard));
        self
    }

    #[cfg(unix)]
    pub(crate) fn new_relay(socket: std::path::PathBuf, bot: i64) -> Self {
        let mut client = Self::disabled();
        client.enabled = true;
        client.direct_relay = Some((socket, bot));
        client
    }

    fn check_provider(&self) -> Result<()> {
        self.check_adapter()?;
        #[cfg(unix)]
        if self.direct_relay.is_some() {
            bail!("The Gateway relay owns no Bot API connection");
        }
        Ok(())
    }

    pub fn is_available(&self) -> bool {
        self.enabled
    }

    fn check_adapter(&self) -> Result<()> {
        if !self.enabled {
            bail!("Telegram adapter disabled; no API operation was attempted");
        }
        Ok(())
    }

    fn check_publication(&self) -> Result<()> {
        self.check_adapter()?;
        if let Some(guard) = &self.publication_guard
            && !guard()?
        {
            return Err(anyhow::Error::new(PublicationRetired));
        }
        Ok(())
    }

    pub fn new(token: String, api_base: String) -> Self {
        Self {
            enabled: true,
            #[cfg(unix)]
            direct_relay: None,
            http: reqwest::Client::new(),
            token,
            api_base: api_base.trim_end_matches('/').to_string(),
            outbound: Arc::new(OutboundRateLimiter::default()),
            local_file_root: None,
            publication_guard: None,
            capture_message_reactions: false,
        }
    }

    /// No credentials or routable network destination, even if a new call site
    /// forgets the normal publication check. Never synthesize a Telegram ACK.
    pub fn disabled() -> Self {
        let mut client = Self::new(String::new(), "disabled://telegram".into());
        client.enabled = false;
        client
    }

    pub fn with_reaction_capture(mut self, enabled: bool) -> Self {
        self.capture_message_reactions = enabled;
        self
    }

    pub fn with_local_file_root(mut self, root: Option<std::path::PathBuf>) -> Result<Self> {
        if let Some(root) = &root {
            let endpoint = reqwest::Url::parse(&self.api_base)?;
            if !matches!(
                endpoint.host_str(),
                Some("127.0.0.1" | "[::1]" | "::1" | "localhost")
            ) {
                bail!("local file storage requires a loopback Bot API endpoint");
            }
            // Validate the configured boundary without following any symlink.
            open_local_file(root, root, true)?;
        }
        self.local_file_root = root;
        Ok(self)
    }

    pub async fn get_me(&self) -> Result<User> {
        self.post::<(), User>("getMe", None).await
    }

    pub async fn get_updates(&self, offset: Option<i64>, timeout: u32) -> Result<Vec<Update>> {
        #[derive(Serialize)]
        struct Payload {
            offset: Option<i64>,
            timeout: u32,
            allowed_updates: Vec<&'static str>,
        }

        let mut allowed_updates = vec!["message", "callback_query"];
        if self.capture_message_reactions {
            allowed_updates.push("message_reaction");
        }
        let updates: Vec<serde_json::Value> = self
            .post_with_timeout(
                "getUpdates",
                Some(&Payload {
                    offset,
                    timeout,
                    allowed_updates,
                }),
                Duration::from_secs(timeout as u64).saturating_add(TELEGRAM_GET_UPDATES_GRACE),
            )
            .await?;
        updates.into_iter().map(Update::from_poll).collect()
    }

    pub async fn set_my_commands(&self, commands: &[BotCommand]) -> Result<()> {
        #[derive(Serialize)]
        struct Payload<'a> {
            commands: &'a [BotCommand],
        }

        let _: bool = self
            .post("setMyCommands", Some(&Payload { commands }))
            .await?;
        Ok(())
    }

    pub async fn send_message(&self, request: SendMessage) -> Result<Message> {
        let chat_id = request.chat_id;
        if let Ok(kept) = ANSWERS.try_with(Arc::clone) {
            if let Ok(mut kept) = kept.lock() {
                kept.push(crate::render::plain(&request.text));
            }
            return Ok(serde_json::from_value(
                serde_json::json!({"message_id": 0, "chat": {"id": chat_id, "type": "private"}}),
            )?);
        }
        self.post_outbound(chat_id, "sendMessage", Some(&request))
            .await
    }

    /// Select the exact payload after outbound cooldown, immediately before one
    /// HTTP attempt. The controller can recheck an unsent result at this seam.
    /// `topic` is the topic the message will be sent to: it waits for another
    /// topic's draft preview to end first.
    pub async fn send_message_checked<F, C>(
        &self,
        chat: i64,
        topic: Option<i64>,
        prepare: F,
    ) -> Result<Option<(Message, C)>>
    where
        F: FnOnce() -> Result<Option<(SendMessage, C)>>,
    {
        self.check_adapter()?;
        self.outbound.settle_drafts(chat, topic).await;
        self.outbound.wait(chat).await;
        let Some((message, context)) = prepare()? else {
            return Ok(None);
        };
        self.projection_text(chat, message)
            .await
            .map(|message| Some((message, context)))
    }

    /// Whether Telegram asked to wait, and a message to this chat would: longer
    /// than their ordinary pace.
    pub(crate) async fn rests(&self, chat: i64) -> bool {
        let (state, now) = (self.outbound.state.lock().await, Instant::now());
        state.next_available_at(chat, now) > now + outbound_interval_for_chat(chat)
    }

    pub(crate) async fn wait_projection(&self, chat: i64) -> Result<()> {
        self.check_adapter()?;
        self.outbound.wait(chat).await;
        Ok(())
    }

    /// As `wait_projection`, for a new message in `topic`: first waits for
    /// another topic's draft preview to end.
    pub(crate) async fn wait_projection_in(&self, chat: i64, topic: Option<i64>) -> Result<()> {
        self.check_adapter()?;
        self.outbound.settle_drafts(chat, topic).await;
        self.outbound.wait(chat).await;
        Ok(())
    }

    pub(crate) async fn projection_backoff(&self, chat: i64, seconds: u64) {
        self.outbound.backoff(chat, seconds).await;
    }

    pub(crate) async fn projection_text(&self, chat: i64, message: SendMessage) -> Result<Message> {
        if message.chat_id != chat {
            bail!("Checked publication changed its return chat");
        }
        let result = self.post("sendMessage", Some(&message)).await;
        if let Err(error) = &result {
            self.outbound.note_retry_after(chat, error).await;
        }
        result
    }

    /// Open Telegram's reply composer while retaining the same delivery limits.
    pub async fn send_force_reply(&self, message: SendMessage) -> Result<Message> {
        if message.reply_markup.is_some() {
            bail!("ForceReply cannot be combined with an inline keyboard");
        }
        #[derive(Serialize)]
        struct ForceReply {
            force_reply: bool,
            input_field_placeholder: &'static str,
        }
        #[derive(Serialize)]
        struct Request<'a> {
            #[serde(flatten)]
            message: &'a SendMessage,
            reply_markup: ForceReply,
        }
        self.post_outbound(
            message.chat_id,
            "sendMessage",
            Some(&Request {
                message: &message,
                reply_markup: ForceReply {
                    force_reply: true,
                    input_field_placeholder: "Your answer",
                },
            }),
        )
        .await
    }

    pub async fn send_chat_action(
        &self,
        chat_id: i64,
        message_thread_id: Option<i64>,
        action: ChatAction,
    ) -> Result<bool> {
        #[derive(Serialize)]
        struct Payload<'a> {
            chat_id: i64,
            message_thread_id: Option<i64>,
            action: &'a str,
        }

        self.post(
            "sendChatAction",
            Some(&Payload {
                chat_id,
                message_thread_id,
                action: action.as_str(),
            }),
        )
        .await
    }

    /// Best-effort visible receipt on a human's original message. A reaction
    /// says the Gateway received the message; it is not a reply and not proof
    /// that the native session read it.
    pub async fn set_message_reaction(
        &self,
        chat_id: i64,
        message_id: i64,
        emoji: &str,
    ) -> Result<bool> {
        self.post_message_reaction(chat_id, message_id, Some(emoji))
            .await
    }

    /// Best-effort removal of the bot's reaction on a human's original.
    pub async fn clear_message_reaction(&self, chat_id: i64, message_id: i64) -> Result<bool> {
        self.post_message_reaction(chat_id, message_id, None).await
    }

    async fn post_message_reaction(
        &self,
        chat_id: i64,
        message_id: i64,
        emoji: Option<&str>,
    ) -> Result<bool> {
        #[derive(Serialize)]
        struct Reaction<'a> {
            #[serde(rename = "type")]
            kind: &'a str,
            emoji: &'a str,
        }
        #[derive(Serialize)]
        struct Payload<'a> {
            chat_id: i64,
            message_id: i64,
            reaction: Vec<Reaction<'a>>,
        }

        self.post(
            "setMessageReaction",
            Some(&Payload {
                chat_id,
                message_id,
                reaction: emoji
                    .map(|emoji| Reaction {
                        kind: "emoji",
                        emoji,
                    })
                    .into_iter()
                    .collect(),
            }),
        )
        .await
    }

    pub async fn edit_message_text(&self, request: EditMessageText) -> Result<Message> {
        let chat_id = request.chat_id;
        self.post_outbound(chat_id, "editMessageText", Some(&request))
            .await
    }

    pub async fn answer_callback_query(&self, callback_query_id: &str) -> Result<bool> {
        #[derive(Serialize)]
        struct Payload<'a> {
            callback_query_id: &'a str,
        }

        self.post("answerCallbackQuery", Some(&Payload { callback_query_id }))
            .await
    }

    pub async fn send_photo(
        &self,
        chat_id: i64,
        message_thread_id: Option<i64>,
        path: &std::path::Path,
        file_name: &str,
        mime_type: Option<&str>,
    ) -> Result<Message> {
        self.post_multipart_message(
            "sendPhoto",
            chat_id,
            message_thread_id,
            "photo",
            path,
            file_name,
            mime_type,
        )
        .await
    }

    pub async fn send_document(
        &self,
        chat_id: i64,
        message_thread_id: Option<i64>,
        path: &std::path::Path,
        file_name: &str,
        mime_type: Option<&str>,
    ) -> Result<Message> {
        self.post_multipart_message(
            "sendDocument",
            chat_id,
            message_thread_id,
            "document",
            path,
            file_name,
            mime_type,
        )
        .await
    }

    pub async fn send_audio(
        &self,
        chat_id: i64,
        message_thread_id: Option<i64>,
        path: &std::path::Path,
        file_name: &str,
        mime_type: Option<&str>,
    ) -> Result<Message> {
        self.post_multipart_message(
            "sendAudio",
            chat_id,
            message_thread_id,
            "audio",
            path,
            file_name,
            mime_type,
        )
        .await
    }

    pub async fn send_video(
        &self,
        chat_id: i64,
        message_thread_id: Option<i64>,
        path: &std::path::Path,
        file_name: &str,
        mime_type: Option<&str>,
    ) -> Result<Message> {
        self.post_multipart_message(
            "sendVideo",
            chat_id,
            message_thread_id,
            "video",
            path,
            file_name,
            mime_type,
        )
        .await
    }

    pub async fn create_forum_topic(&self, chat_id: i64, name: &str) -> Result<ForumTopic> {
        self.create_forum_topic_checked(chat_id, name, || Ok(()))
            .await
    }

    /// Revalidate and reserve one topic mutation after the shared outbound wait.
    pub async fn create_forum_topic_checked<F>(
        &self,
        chat_id: i64,
        name: &str,
        prepare: F,
    ) -> Result<ForumTopic>
    where
        F: FnOnce() -> Result<()>,
    {
        self.check_adapter()?;
        #[derive(Serialize)]
        struct Payload<'a> {
            chat_id: i64,
            name: &'a str,
        }
        self.outbound.wait(chat_id).await;
        prepare()?;
        let result = self
            .post("createForumTopic", Some(&Payload { chat_id, name }))
            .await;
        if let Err(error) = &result {
            self.outbound.note_retry_after(chat_id, error).await;
        }
        result
    }

    pub async fn close_forum_topic(&self, chat_id: i64, message_thread_id: i64) -> Result<bool> {
        #[derive(Serialize)]
        struct Payload {
            chat_id: i64,
            message_thread_id: i64,
        }

        self.post_outbound(
            chat_id,
            "closeForumTopic",
            Some(&Payload {
                chat_id,
                message_thread_id,
            }),
        )
        .await
    }

    pub async fn delete_forum_topic(&self, chat_id: i64, message_thread_id: i64) -> Result<bool> {
        #[derive(Serialize)]
        struct Payload {
            chat_id: i64,
            message_thread_id: i64,
        }

        self.post_outbound(
            chat_id,
            "deleteForumTopic",
            Some(&Payload {
                chat_id,
                message_thread_id,
            }),
        )
        .await
    }

    pub async fn edit_forum_topic(
        &self,
        chat_id: i64,
        message_thread_id: i64,
        name: &str,
    ) -> Result<bool> {
        #[derive(Serialize)]
        struct Payload<'a> {
            chat_id: i64,
            message_thread_id: i64,
            name: &'a str,
        }

        self.post_outbound(
            chat_id,
            "editForumTopic",
            Some(&Payload {
                chat_id,
                message_thread_id,
                name,
            }),
        )
        .await
    }

    pub async fn get_forum_topic_icon_stickers(&self) -> Result<Vec<TopicIconSticker>> {
        self.post::<(), Vec<TopicIconSticker>>("getForumTopicIconStickers", None)
            .await
    }

    pub async fn edit_forum_topic_icon(
        &self,
        chat_id: i64,
        message_thread_id: i64,
        icon_custom_emoji_id: &str,
    ) -> Result<bool> {
        #[derive(Serialize)]
        struct Payload<'a> {
            chat_id: i64,
            message_thread_id: i64,
            icon_custom_emoji_id: &'a str,
        }
        self.post_outbound(
            chat_id,
            "editForumTopic",
            Some(&Payload {
                chat_id,
                message_thread_id,
                icon_custom_emoji_id,
            }),
        )
        .await
    }

    /// Ok(false) without a request when another topic of the chat holds the
    /// draft preview (see `OutboundRateLimiter::admit_draft`).
    pub async fn send_message_draft(&self, request: SendMessageDraft) -> Result<bool> {
        let chat_id = request.chat_id;
        self.check_adapter()?;
        self.outbound.wait(chat_id).await;
        if !self
            .outbound
            .admit_draft(chat_id, request.message_thread_id, Instant::now())
        {
            return Ok(false);
        }
        let result = self.post("sendMessageDraft", Some(&request)).await;
        if let Err(error) = &result {
            self.outbound.note_retry_after(chat_id, error).await;
        }
        result
    }

    pub(crate) async fn get_file(&self, file_id: &str) -> Result<File> {
        #[derive(Serialize)]
        struct Payload<'a> {
            file_id: &'a str,
        }

        self.post_with_timeout(
            "getFile",
            Some(&Payload { file_id }),
            TELEGRAM_DOWNLOAD_TIMEOUT,
        )
        .await
    }

    /// Resolve and save a Telegram original in the Gateway's chosen workspace.
    pub(crate) async fn save_attachment(
        &self,
        file_id: &str,
        max_bytes: Option<u64>,
        destination: impl FnOnce(&str) -> (std::path::PathBuf, String),
    ) -> Result<(std::path::PathBuf, String)> {
        self.check_adapter()?;
        #[cfg(unix)]
        if let Some((socket, bot)) = &self.direct_relay {
            let download = crate::tele_daimon::projection::Download::open(
                socket,
                *bot,
                file_id,
                max_bytes,
                || self.check_publication(),
            )
            .await?;
            let (path, name) = destination(download.extension());
            let (temporary, mut output) = Self::attachment_temporary(&path)?;
            download
                .copy_into(&mut output, || self.check_publication())
                .await?;
            Self::publish_attachment(temporary, output, &path).await?;
            return Ok((path, name));
        }
        let file = self
            .get_file(file_id)
            .await
            .context("telegram getFile failed")?;
        let source = file.file_path.context("telegram file_path missing")?;
        let (path, name) = destination(Self::attachment_extension(&source));
        if let Some(limit) = max_bytes {
            self.download_file_limited(&source, &path, file.file_size, limit)
                .await?;
        } else {
            self.download_file(&source, &path, file.file_size).await?;
        }
        Ok((path, name))
    }

    pub(crate) fn attachment_extension(source: &str) -> &str {
        std::path::Path::new(source)
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("bin")
    }

    #[cfg(unix)]
    pub(crate) fn attachment_relay_extension<'a>(&self, source: &'a str) -> &'a str {
        let extension = Self::attachment_extension(source);
        if extension.is_empty()
            || extension.len() > 64
            || !extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
            || (!self.token.is_empty() && extension.contains(&self.token))
        {
            return "bin";
        }
        extension
    }

    fn attachment_temporary(
        destination: &std::path::Path,
    ) -> Result<(tempfile::NamedTempFile, tokio::fs::File)> {
        let directory = destination
            .parent()
            .context("attachment destination has no parent")?;
        let temporary = tempfile::NamedTempFile::new_in(directory)?;
        let output = tokio::fs::File::from_std(temporary.reopen()?);
        Ok((temporary, output))
    }

    async fn publish_attachment(
        temporary: tempfile::NamedTempFile,
        mut output: tokio::fs::File,
        destination: &std::path::Path,
    ) -> Result<()> {
        use tokio::io::AsyncWriteExt;
        output.flush().await?;
        output.sync_all().await?;
        drop(output);
        temporary
            .persist_noclobber(destination)
            .map_err(|error| error.error)?;
        Ok(())
    }

    /// Stream into a private temporary file; publish only a complete download.
    pub async fn download_file(
        &self,
        file_path: &str,
        destination: &std::path::Path,
        expected_size: Option<u64>,
    ) -> Result<()> {
        self.download_file_with_timeout(
            file_path,
            destination,
            expected_size,
            TELEGRAM_DOWNLOAD_TIMEOUT,
        )
        .await
    }

    async fn download_file_with_timeout(
        &self,
        file_path: &str,
        destination: &std::path::Path,
        expected_size: Option<u64>,
        timeout: Duration,
    ) -> Result<()> {
        self.download_file_bounded(file_path, destination, expected_size, timeout, None)
            .await
    }

    /// Bound transfer itself, including chunked responses and growing local files.
    pub async fn download_file_limited(
        &self,
        file_path: &str,
        destination: &std::path::Path,
        expected_size: Option<u64>,
        max_bytes: u64,
    ) -> Result<()> {
        self.download_file_bounded(
            file_path,
            destination,
            expected_size,
            TELEGRAM_DOWNLOAD_TIMEOUT,
            Some(max_bytes),
        )
        .await
    }

    async fn download_file_bounded(
        &self,
        file_path: &str,
        destination: &std::path::Path,
        expected_size: Option<u64>,
        timeout: Duration,
        max_bytes: Option<u64>,
    ) -> Result<()> {
        let (temporary, mut output) = Self::attachment_temporary(destination)?;
        self.copy_attachment(file_path, expected_size, timeout, max_bytes, &mut output)
            .await?;
        Self::publish_attachment(temporary, output, destination).await
    }

    pub(crate) async fn copy_attachment(
        &self,
        file_path: &str,
        expected_size: Option<u64>,
        timeout: Duration,
        max_bytes: Option<u64>,
        output: &mut (impl tokio::io::AsyncWrite + Unpin),
    ) -> Result<u64> {
        self.check_provider()?;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        if max_bytes.is_some_and(|limit| expected_size.is_some_and(|size| size > limit)) {
            return Err(AttachmentTooLarge.into());
        }

        if file_path.starts_with('/') {
            let root = self.local_file_root.as_deref().context(
                "unsupported Telegram file path: trusted local storage is not configured",
            )?;
            let source = open_local_file(root, std::path::Path::new(file_path), false)?;
            let mut source = tokio::fs::File::from_std(source);
            let expected = source.metadata().await?.len();
            if expected_size.is_some_and(|size| size != expected) {
                bail!("local Telegram attachment size differs from getFile");
            }
            if max_bytes.is_some_and(|limit| expected > limit) {
                return Err(AttachmentTooLarge.into());
            }
            let received = if let Some(limit) = max_bytes {
                tokio::time::timeout(
                    timeout,
                    tokio::io::copy(&mut (&mut source).take(limit.saturating_add(1)), output),
                )
                .await
            } else {
                tokio::time::timeout(timeout, tokio::io::copy(&mut source, output)).await
            }
            .context("local attachment copy timed out")??;
            if max_bytes.is_some_and(|limit| received > limit) {
                return Err(AttachmentTooLarge.into());
            }
            if received != expected || source.metadata().await?.len() != expected {
                bail!("incomplete local Telegram file copy");
            }
            return Ok(received);
        }
        if file_path.contains('\\')
            || file_path
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
        {
            bail!("unsupported Telegram file path");
        }
        let mut url = reqwest::Url::parse(&self.api_base)?;
        url.path_segments_mut()
            .map_err(|_| anyhow::anyhow!("invalid Telegram API base"))?
            .pop_if_empty()
            .push("file")
            .push(&format!("bot{}", self.token))
            .extend(file_path.split('/'));
        let mut response = self
            .http
            .get(url)
            .timeout(timeout)
            .send()
            .await
            .map_err(reqwest::Error::without_url)
            .context("telegram getFile download failed")?;
        let status = response.status();
        if !status.is_success() {
            bail!("telegram file download failed with status {status}");
        }
        let expected = response.content_length();
        if max_bytes.is_some_and(|limit| expected.is_some_and(|size| size > limit)) {
            return Err(AttachmentTooLarge.into());
        }
        let mut received = 0u64;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            received = received
                .checked_add(chunk.len() as u64)
                .context("Telegram attachment size overflow")?;
            if max_bytes.is_some_and(|limit| received > limit) {
                return Err(AttachmentTooLarge.into());
            }
            output.write_all(&chunk).await?;
        }
        if expected.is_some_and(|length| length != received)
            || expected_size.is_some_and(|length| length != received)
        {
            bail!("incomplete Telegram file download");
        }
        Ok(received)
    }

    async fn post<T, R>(&self, method: &str, payload: Option<&T>) -> Result<R>
    where
        T: Serialize + ?Sized,
        R: DeserializeOwned,
    {
        self.post_with_timeout(method, payload, TELEGRAM_REQUEST_TIMEOUT)
            .await
    }

    async fn post_outbound<T, R>(
        &self,
        chat_id: i64,
        method: &str,
        payload: Option<&T>,
    ) -> Result<R>
    where
        T: Serialize + ?Sized,
        R: DeserializeOwned,
    {
        if creates_message(method) {
            let thread = payload
                .and_then(|payload| serde_json::to_value(payload).ok())
                .and_then(|value| value.get("message_thread_id").and_then(|t| t.as_i64()));
            self.outbound.settle_drafts(chat_id, thread).await;
        }
        self.outbound.wait(chat_id).await;
        let result = self.post(method, payload).await;
        if let Err(error) = &result {
            self.outbound.note_retry_after(chat_id, error).await;
        }
        result
    }

    async fn post_with_timeout<T, R>(
        &self,
        method: &str,
        payload: Option<&T>,
        timeout: Duration,
    ) -> Result<R>
    where
        T: Serialize + ?Sized,
        R: DeserializeOwned,
    {
        #[cfg(unix)]
        if let Some((socket, bot)) = &self.direct_relay {
            let operation = crate::tele_daimon::projection::JsonMethod::from_api(method)
                .context("Unsupported direct Telegram operation")?;
            let document = payload.map(serde_json::to_value).transpose()?;
            let result = crate::tele_daimon::projection::json(
                socket,
                *bot,
                operation,
                document,
                None,
                None,
                || self.check_publication(),
            )
            .await?;
            return serde_json::from_value(result)
                .map_err(|_| anyhow::anyhow!("telegram {method} JSON decode failed"));
        }
        self.post_local(method, payload, timeout, false, None).await
    }

    #[cfg(unix)]
    pub(crate) async fn direct_json(
        &self,
        method: &str,
        document: Option<&serde_json::Value>,
        strict_denial: bool,
        background: Option<bool>,
    ) -> Result<serde_json::Value> {
        let result = self
            .post_local(
                method,
                document,
                TELEGRAM_REQUEST_TIMEOUT,
                strict_denial,
                background,
            )
            .await?;
        Ok(self.redact_relay_value(result))
    }

    #[cfg(unix)]
    pub(crate) fn credential_fingerprint(&self) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(self.token.as_bytes()))
    }

    #[cfg(unix)]
    pub(crate) fn redact_relay_value(&self, mut result: serde_json::Value) -> serde_json::Value {
        fn redact(value: &mut serde_json::Value, token: &str) {
            match value {
                serde_json::Value::String(text) if text.contains(token) => {
                    *text = text.replace(token, "[redacted]");
                }
                serde_json::Value::Array(items) => {
                    for item in items {
                        redact(item, token);
                    }
                }
                serde_json::Value::Object(entries) => {
                    entries.retain(|key, _| !key.contains(token));
                    for item in entries.values_mut() {
                        redact(item, token);
                    }
                }
                _ => {}
            }
        }
        if !self.token.is_empty() {
            redact(&mut result, &self.token);
        }
        result
    }

    async fn post_local<T, R>(
        &self,
        method: &str,
        payload: Option<&T>,
        timeout: Duration,
        strict_denial: bool,
        background: Option<bool>,
    ) -> Result<R>
    where
        T: Serialize + ?Sized,
        R: DeserializeOwned,
    {
        self.check_provider()?;
        let url = format!("{}/bot{}/{}", self.api_base, self.token, method);
        let mut request = self.http.post(url);
        if let Some(payload) = payload {
            request = request.json(payload);
        }
        request = request.timeout(timeout);
        if let Some(background) = background {
            request = request.header(
                "X-Telecodex-Priority",
                if background {
                    "background"
                } else {
                    "foreground"
                },
            );
        }

        self.check_publication()?;
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                // A connect failure (refused, unreachable, DNS, TLS handshake)
                // happens before the request is written.
                let not_submitted = error.is_connect();
                let error = anyhow::Error::new(error.without_url())
                    .context(format!("telegram {method} request failed"));
                return Err(if not_submitted {
                    error.context(NotSubmitted)
                } else {
                    error
                });
            }
        };
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(reqwest::Error::without_url)
            .with_context(|| format!("telegram {method} response body failed"))?;

        if strict_denial {
            let parsed = serde_json::from_str::<ApiResponse<R>>(&body)
                .map_err(|_| anyhow::anyhow!("Telegram operation response was unconfirmed"))?;
            if !parsed.ok
                && let Some(code) = parsed.error_code.filter(|code| (400..500).contains(code))
            {
                return Err(TelegramError {
                    status: reqwest::StatusCode::from_u16(code)?,
                    description: parsed
                        .description
                        .unwrap_or_default()
                        .replace(&self.token, "[redacted]"),
                    retry_after: parsed
                        .parameters
                        .and_then(|parameters| parameters.retry_after),
                }
                .into());
            }
            anyhow::ensure!(
                status.is_success() && parsed.ok,
                "Telegram operation response was unconfirmed"
            );
            return parsed
                .result
                .context("Telegram response omitted its result");
        }

        if !status.is_success() {
            let parsed = serde_json::from_str::<ApiResponse<R>>(&body).ok();
            if let Some(parsed) = parsed {
                if let Some(parameters) = parsed.parameters {
                    return Err(TelegramError {
                        status,
                        description: parsed
                            .description
                            .unwrap_or_else(|| "telegram api error".to_string())
                            .replace(&self.token, "[redacted]"),
                        retry_after: parameters.retry_after,
                    }
                    .into());
                }
            }
            return Err(TelegramError {
                status,
                description: body.replace(&self.token, "[redacted]"),
                retry_after: None,
            }
            .into());
        }

        // Serde's error can quote a server-controlled value, including a reflected token.
        // Retain the method diagnostic without retaining the raw decoding cause.
        let parsed: ApiResponse<R> = serde_json::from_str(&body)
            .map_err(|_| anyhow::anyhow!("telegram {method} JSON decode failed"))?;
        if !parsed.ok {
            return Err(TelegramError {
                status,
                description: parsed
                    .description
                    .unwrap_or_else(|| "telegram api error".to_string())
                    .replace(&self.token, "[redacted]"),
                retry_after: parsed
                    .parameters
                    .and_then(|parameters| parameters.retry_after),
            }
            .into());
        }

        parsed
            .result
            .ok_or_else(|| anyhow::anyhow!("telegram {method} returned ok without result"))
    }

    #[allow(clippy::too_many_arguments)]
    async fn post_multipart_message(
        &self,
        method: &str,
        chat_id: i64,
        message_thread_id: Option<i64>,
        file_field: &str,
        path: &std::path::Path,
        file_name: &str,
        mime_type: Option<&str>,
    ) -> Result<Message> {
        #[cfg(unix)]
        if let Some((socket, bot)) = &self.direct_relay {
            let file = tokio::fs::File::open(path)
                .await
                .context("Open Telegram upload")?;
            let metadata = file.metadata().await?;
            if !metadata.is_file() {
                bail!("Telegram upload requires a regular file");
            }
            self.wait_projection_in(chat_id, message_thread_id).await?;
            let result = crate::tele_daimon::projection::upload(
                socket,
                *bot,
                chat_id,
                message_thread_id,
                crate::tele_daimon::projection::Upload {
                    field: crate::tele_daimon::projection::UploadKind::from_field(file_field)?,
                    size: metadata.len(),
                    name: file_name.into(),
                    mime: mime_type.map(Into::into),
                },
                file,
                || self.check_publication(),
            )
            .await;
            if let Err(error) = &result {
                self.outbound.note_retry_after(chat_id, error).await;
            }
            return result;
        }
        let bytes = tokio::fs::read(path)
            .await
            .with_context(|| format!("failed to read upload file {}", path.display()))?;
        self.outbound
            .settle_drafts(chat_id, message_thread_id)
            .await;
        self.outbound.wait(chat_id).await;
        self.post_multipart_bytes(
            method,
            chat_id,
            message_thread_id,
            file_field,
            bytes,
            file_name,
            mime_type,
            None,
        )
        .await
    }

    /// Frozen bytes use the same multipart transport and cooldown as ordinary
    /// files. The caller reserves its canonical publication after cooldown.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_file_bytes_checked<F>(
        &self,
        chat: i64,
        topic: Option<i64>,
        field: &str,
        bytes: Vec<u8>,
        name: &str,
        mime: Option<&str>,
        caption: Option<&str>,
        prepare: F,
    ) -> Result<Option<Message>>
    where
        F: FnOnce() -> Result<bool>,
    {
        self.wait_projection_in(chat, topic).await?;
        if !prepare()? {
            return Ok(None);
        }
        self.projection_file(chat, topic, field, bytes, name, mime, caption)
            .await
            .map(Some)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn projection_file(
        &self,
        chat: i64,
        topic: Option<i64>,
        field: &str,
        bytes: Vec<u8>,
        name: &str,
        mime: Option<&str>,
        caption: Option<&str>,
    ) -> Result<Message> {
        let method = match field {
            "photo" => "sendPhoto",
            "audio" => "sendAudio",
            "video" => "sendVideo",
            "document" => "sendDocument",
            _ => bail!("Unsupported retained file transport"),
        };
        self.post_multipart_bytes(method, chat, topic, field, bytes, name, mime, caption)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn post_multipart_bytes(
        &self,
        method: &str,
        chat_id: i64,
        message_thread_id: Option<i64>,
        file_field: &str,
        bytes: Vec<u8>,
        file_name: &str,
        mime_type: Option<&str>,
        caption: Option<&str>,
    ) -> Result<Message> {
        let part = if let Some(mime_type) = mime_type {
            match Part::bytes(bytes.clone())
                .file_name(file_name.to_string())
                .mime_str(mime_type)
            {
                Ok(part) => part,
                Err(_) => Part::bytes(bytes).file_name(file_name.to_string()),
            }
        } else {
            Part::bytes(bytes).file_name(file_name.to_string())
        };

        self.post_multipart_part(
            method,
            chat_id,
            message_thread_id,
            file_field,
            part,
            caption,
            None,
        )
        .await
    }

    /// One upload of a file of this host, as an answer to a message of the
    /// place if it is one. Whoever asks has the pacing.
    #[cfg(unix)]
    pub(crate) async fn upload_file(
        &self,
        (chat, topic): (i64, Option<i64>),
        kind: crate::tele_daimon::projection::UploadKind,
        path: &std::path::Path,
        file: &daimon_client::delivery::File,
        answers: Option<i64>,
    ) -> Result<Message> {
        let source = tokio::fs::File::open(path)
            .await
            .context(NotSubmitted)
            .context("The file to send cannot be read")?;
        let mut part = Part::stream_with_length(source, file.bytes).file_name(file.name.clone());
        if Part::bytes(Vec::new()).mime_str(&file.media_type).is_ok() {
            part = part.mime_str(&file.media_type)?;
        }
        let (method, field) = (kind.method(), kind.field());
        self.post_multipart_part(method, chat, topic, field, part, None, answers)
            .await
    }

    #[cfg(unix)]
    pub(crate) async fn upload_stream(
        &self,
        chat: i64,
        topic: Option<i64>,
        upload: crate::tele_daimon::projection::Upload<'_>,
        input: tokio::net::unix::OwnedReadHalf,
    ) -> Result<Message> {
        use tokio::io::AsyncReadExt;
        let bytes = futures_util::stream::try_unfold(
            (input, upload.size),
            |(mut input, remaining)| async move {
                if remaining == 0 {
                    return Ok(None);
                }
                let mut chunk = vec![0u8; remaining.min(64 * 1024) as usize];
                let count = input.read(&mut chunk).await?;
                if count == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "Incomplete Telegram upload stream",
                    ));
                }
                chunk.truncate(count);
                Ok(Some((chunk, (input, remaining - count as u64))))
            },
        );
        let mut part = Part::stream_with_length(reqwest::Body::wrap_stream(bytes), upload.size)
            .file_name(upload.name.into_owned());
        if let Some(mime) = upload.mime
            && Part::bytes(Vec::new()).mime_str(&mime).is_ok()
        {
            part = part.mime_str(&mime)?;
        }
        self.post_multipart_part(
            upload.field.method(),
            chat,
            topic,
            upload.field.field(),
            part,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn post_multipart_part(
        &self,
        method: &str,
        chat_id: i64,
        message_thread_id: Option<i64>,
        file_field: &str,
        part: Part,
        caption: Option<&str>,
        answers: Option<i64>,
    ) -> Result<Message> {
        self.check_provider()?;
        let url = format!("{}/bot{}/{}", self.api_base, self.token, method);
        let mut form = Form::new()
            .text("chat_id", chat_id.to_string())
            .part(file_field.to_string(), part);
        if let Some(thread_id) = message_thread_id {
            form = form.text("message_thread_id", thread_id.to_string());
        }

        if let Some(caption) = caption {
            form = form.text("caption", caption.to_owned());
        }
        if let Some(message) = answers {
            form = form.text("reply_parameters", answering(message).to_string());
        }
        self.check_publication()?;
        let response = self
            .http
            .post(url)
            .multipart(form)
            .timeout(TELEGRAM_UPLOAD_TIMEOUT)
            .send()
            .await
            .map_err(|error| {
                let not_submitted = error.is_connect();
                let error = anyhow::Error::new(error.without_url())
                    .context(format!("telegram {method} multipart request failed"));
                if not_submitted {
                    error.context(NotSubmitted)
                } else {
                    error
                }
            })?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(reqwest::Error::without_url)
            .with_context(|| format!("telegram {method} response body failed"))?;

        if !status.is_success() {
            let parsed = serde_json::from_str::<ApiResponse<Message>>(&body).ok();
            if let Some(parsed) = parsed {
                if let Some(parameters) = parsed.parameters {
                    if let Some(retry_after) = parameters.retry_after {
                        self.outbound.backoff(chat_id, retry_after).await;
                    }
                    return Err(TelegramError {
                        status,
                        description: parsed
                            .description
                            .unwrap_or_else(|| "telegram api error".to_string())
                            .replace(&self.token, "[redacted]"),
                        retry_after: parameters.retry_after,
                    }
                    .into());
                }
            }
            return Err(TelegramError {
                status,
                description: body.replace(&self.token, "[redacted]"),
                retry_after: None,
            }
            .into());
        }

        let parsed: ApiResponse<Message> = serde_json::from_str(&body)
            .map_err(|_| anyhow::anyhow!("telegram {method} JSON decode failed"))?;
        if !parsed.ok {
            if let Some(retry_after) = parsed
                .parameters
                .as_ref()
                .and_then(|parameters| parameters.retry_after)
            {
                self.outbound.backoff(chat_id, retry_after).await;
            }
            return Err(TelegramError {
                status,
                description: parsed
                    .description
                    .unwrap_or_else(|| "telegram api error".to_string())
                    .replace(&self.token, "[redacted]"),
                retry_after: parsed
                    .parameters
                    .and_then(|parameters| parameters.retry_after),
            }
            .into());
        }

        parsed
            .result
            .ok_or_else(|| anyhow::anyhow!("telegram {method} returned ok without result"))
    }
}

#[derive(Debug)]
struct OutboundRateLimiter {
    state: Mutex<OutboundLimiterState>,
    drafts: std::sync::Mutex<HashMap<i64, LiveDraft>>,
    drafts_changed: tokio::sync::Notify,
}

impl Default for OutboundRateLimiter {
    fn default() -> Self {
        Self {
            state: Mutex::new(OutboundLimiterState::default()),
            drafts: std::sync::Mutex::new(HashMap::new()),
            drafts_changed: tokio::sync::Notify::new(),
        }
    }
}

/// Telegram shows a sendMessageDraft preview for 30 seconds after its last
/// update, or until the bot sends a message in that chat (Bot API).
const TELEGRAM_DRAFT_LIFETIME: Duration = Duration::from_secs(31);

/// The draft preview a private chat may be showing, and in which topic.
#[derive(Debug, Clone, Copy)]
struct LiveDraft {
    topic: Option<i64>,
    until: Instant,
    /// A message for another topic of this chat waits for this preview to end.
    yielding: bool,
}

fn draft_topic(thread: Option<i64>) -> Option<i64> {
    thread.filter(|thread| *thread != 0)
}

/// Methods that put a new message in a chat (and so end its draft preview).
/// That a message answers this one, which may be gone by then.
pub(crate) fn answering(message: i64) -> serde_json::Value {
    serde_json::json!({"message_id": message, "allow_sending_without_reply": true})
}

fn creates_message(method: &str) -> bool {
    (method.starts_with("send")
        && !matches!(
            method,
            "sendMessageDraft" | "sendRichMessageDraft" | "sendChatAction"
        ))
        || method.starts_with("copyMessage")
        || method.starts_with("forwardMessage")
}

impl OutboundRateLimiter {
    async fn wait(&self, chat_id: i64) {
        loop {
            let next = {
                let mut state = self.state.lock().await;
                state.acquire(chat_id, Instant::now())
            };
            match next {
                Ok(()) => return,
                Err(next_at) => {
                    let wait = next_at.saturating_duration_since(Instant::now());
                    if !wait.is_zero() {
                        sleep(wait).await;
                    }
                }
            }
        }
    }

    /// Whether a draft preview may be shown in this topic now; records it if so.
    ///
    /// A private chat with topics shows one bot draft at a time, and Telegram
    /// clients display the bot's next message where that draft was, in the topic
    /// the person is reading, whatever topic the message belongs to (a Refactor
    /// reply seen in #Perillas that was gone on reopening it, 2026-12-13). So a
    /// draft is refused while another topic's draft is live, and while a message
    /// for another topic waits for this one to end.
    fn admit_draft(&self, chat_id: i64, thread: Option<i64>, now: Instant) -> bool {
        let topic = draft_topic(thread);
        let mut drafts = self.drafts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(live) = drafts.get(&chat_id)
            && live.until > now
            && (live.topic != topic || live.yielding)
        {
            return false;
        }
        drafts.insert(
            chat_id,
            LiveDraft {
                topic,
                until: now + TELEGRAM_DRAFT_LIFETIME,
                yielding: false,
            },
        );
        true
    }

    /// Before a message for this topic: wait while another topic of the chat
    /// shows a draft preview (no longer than its lifetime; it is not renewed
    /// meanwhile). A message in the draft's own topic ends the preview.
    async fn settle_drafts(&self, chat_id: i64, thread: Option<i64>) {
        let topic = draft_topic(thread);
        loop {
            let notified = self.drafts_changed.notified();
            let wait = {
                let mut drafts = self.drafts.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                match drafts.get_mut(&chat_id) {
                    None => return,
                    Some(live) if live.until > now && live.topic != topic => {
                        live.yielding = true;
                        live.until - now
                    }
                    Some(_) => {
                        drafts.remove(&chat_id);
                        drop(drafts);
                        self.drafts_changed.notify_waiters();
                        return;
                    }
                }
            };
            tokio::select! {
                _ = sleep(wait) => {}
                _ = notified => {}
            }
        }
    }

    async fn note_retry_after(&self, chat_id: i64, error: &anyhow::Error) {
        if let Some(retry_after) = telegram_retry_after(error) {
            self.backoff(chat_id, retry_after).await;
        }
    }

    async fn backoff(&self, chat_id: i64, retry_after: u64) {
        let mut state = self.state.lock().await;
        state.backoff(chat_id, Instant::now(), retry_after);
    }
}

#[derive(Debug, Default)]
struct OutboundLimiterState {
    next_global_at: Option<Instant>,
    next_chat_at: HashMap<i64, Instant>,
}

impl OutboundLimiterState {
    fn acquire(&mut self, chat_id: i64, now: Instant) -> std::result::Result<(), Instant> {
        let slot = self.next_available_at(chat_id, now);
        if slot > now {
            return Err(slot);
        }
        self.next_global_at =
            Some(now + Duration::from_millis(TELEGRAM_GLOBAL_OUTBOUND_INTERVAL_MS));
        self.next_chat_at
            .insert(chat_id, now + outbound_interval_for_chat(chat_id));
        Ok(())
    }

    fn next_available_at(&self, chat_id: i64, now: Instant) -> Instant {
        let next_global = self.next_global_at.unwrap_or(now);
        let next_chat = self.next_chat_at.get(&chat_id).copied().unwrap_or(now);
        next_global.max(next_chat).max(now)
    }

    fn backoff(&mut self, chat_id: i64, now: Instant, retry_after: u64) {
        let until = now + Duration::from_secs(retry_after.saturating_add(1));
        self.next_global_at = Some(self.next_global_at.unwrap_or(now).max(until));
        let next_chat = self.next_chat_at.entry(chat_id).or_insert(now);
        *next_chat = (*next_chat).max(until);
    }
}

pub fn outbound_interval_for_chat(chat_id: i64) -> Duration {
    if chat_id < 0 {
        Duration::from_millis(TELEGRAM_GROUP_OUTBOUND_INTERVAL_MS)
    } else {
        Duration::from_millis(TELEGRAM_PRIVATE_OUTBOUND_INTERVAL_MS)
    }
}

pub(crate) fn telegram_retry_after(error: &anyhow::Error) -> Option<u64> {
    error
        .downcast_ref::<TelegramError>()
        .and_then(|telegram| telegram.retry_after)
}

#[derive(Debug)]
pub struct TelegramError {
    pub status: StatusCode,
    pub description: String,
    pub retry_after: Option<u64>,
}

impl fmt::Display for TelegramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "telegram api error {}: {}",
            self.status, self.description
        )
    }
}

impl Error for TelegramError {}

#[derive(Debug, Deserialize)]
struct ApiResponse<T> {
    ok: bool,
    result: Option<T>,
    error_code: Option<u16>,
    description: Option<String>,
    parameters: Option<ResponseParameters>,
}

#[derive(Debug, Deserialize)]
struct ResponseParameters {
    retry_after: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Update {
    pub update_id: i64,
    pub message: Option<Message>,
    pub callback_query: Option<CallbackQuery>,
    /// Preserve the complete event in the existing private ingress journal.
    /// Raw JSON keeps actor and future reaction types without narrowing receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_reaction: Option<serde_json::Value>,
    /// Set at authenticated Bot API ingress before narrowing the raw message.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) direct_human_text: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) direct_human_attachment: bool,
    /// Evidence from authenticated Bot API polling. This describes copied
    /// context and cannot supply direct human authorisation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) forwarded_origin: Option<serde_json::Value>,
    /// What the message replies to, where [`ReplyMessage`] does not carry it:
    /// the chosen part of a text, or a file by its name and caption. Data for
    /// the new core's prompt; it routes and authorises nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) quoted: Option<String>,
}

/// See [`Update::quoted`]. A topic's own creation message, which Telegram
/// names as what every first message replies to, is none.
fn quoted(message: &serde_json::Value) -> Option<String> {
    let said = |v: &serde_json::Value| {
        v.as_str()
            .filter(|t| !t.trim().is_empty())
            .map(str::to_owned)
    };
    let reply = &message["reply_to_message"];
    if let Some(part) = said(&message["quote"]["text"]) {
        return Some(part);
    }
    if said(&reply["text"]).is_some() {
        return None;
    }
    let present = |kind: &&str| match &reply[*kind] {
        serde_json::Value::Array(sizes) => !sizes.is_empty(),
        file => file.is_object(),
    };
    let kind = [
        "photo",
        "voice",
        "audio",
        "video",
        "video_note",
        "animation",
        "document",
    ]
    .into_iter()
    .find(present)?;
    let what = match said(&reply[kind]["file_name"]) {
        Some(name) => format!("[{kind} {name}]"),
        None => format!("[{kind}]"),
    };
    Some(match said(&reply["caption"]) {
        Some(caption) => format!("{what} {caption}"),
        None => what,
    })
}

impl Update {
    pub(crate) fn from_journal(payload: &str, media_group_id: Option<String>) -> Result<Self> {
        let mut input: Self = serde_json::from_str(payload)?;
        if let Some(message) = input.message.as_mut() {
            message.media_group_id = media_group_id;
        }
        Ok(input)
    }

    pub(crate) fn from_poll(raw: serde_json::Value) -> Result<Self> {
        let human_origin = raw.get("message").is_some_and(|message| {
            [
                "forward_origin",
                "forward_date",
                "forward_from",
                "forward_from_chat",
                "forward_sender_name",
                "sender_chat",
                "via_bot",
                "sender_business_bot",
                "is_automatic_forward",
                "is_from_offline",
            ]
            .iter()
            .all(|field| message.get(field).is_none_or(serde_json::Value::is_null))
        });
        let selected_forward = raw.get("message").and_then(|message| {
            let origin = message.get("forward_origin")?.as_object()?;
            let manual = [
                "sender_chat",
                "via_bot",
                "sender_business_bot",
                "is_automatic_forward",
                "is_from_offline",
            ]
            .iter()
            .all(|field| message.get(field).is_none_or(serde_json::Value::is_null));
            manual.then(|| serde_json::Value::Object(origin.clone()))
        });
        let quoted = raw.get("message").and_then(quoted);
        let mut update: Self = serde_json::from_value(raw)?;
        update.quoted = quoted;
        update.forwarded_origin = selected_forward.filter(|_| {
            update
                .message
                .as_ref()
                .is_some_and(|message| message.from.as_ref().is_some_and(|sender| !sender.is_bot))
        });
        update.direct_human_text = human_origin
            && update.message.as_ref().is_some_and(|message| {
                message.from.as_ref().is_some_and(|sender| !sender.is_bot)
                    && message
                        .text
                        .as_ref()
                        .is_some_and(|text| !text.trim().is_empty())
                    && message.is_text_only()
            });
        update.direct_human_attachment = human_origin
            && update.message.as_ref().is_some_and(|message| {
                message.from.as_ref().is_some_and(|sender| !sender.is_bot)
                    && message.has_own_attachment()
            });
        Ok(update)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub message_id: i64,
    pub message_thread_id: Option<i64>,
    /// Group identifier scoped to this chat; each member keeps its own update ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_group_id: Option<String>,
    /// When Telegram got it (unix seconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<i64>,
    pub from: Option<User>,
    pub chat: Chat,
    pub text: Option<String>,
    pub reply_to_message: Option<ReplyMessage>,
    pub caption: Option<String>,
    #[serde(default)]
    pub photo: Vec<PhotoSize>,
    pub document: Option<Document>,
    pub audio: Option<Audio>,
    pub voice: Option<Voice>,
    pub video: Option<Video>,
    pub sticker: Option<Sticker>,
    pub forum_topic_edited: Option<ForumTopicEdited>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forum_topic_created: Option<ForumTopicCreated>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forum_topic_closed: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forum_topic_reopened: Option<serde_json::Value>,
}

impl Message {
    pub(crate) fn has_own_attachment(&self) -> bool {
        !self.photo.is_empty()
            || self.document.is_some()
            || self.audio.is_some()
            || self.voice.is_some()
            || self.video.is_some()
            || self.sticker.is_some()
    }

    pub(crate) fn attachment_caption(&self) -> &str {
        self.caption
            .as_deref()
            .or(self.text.as_deref())
            .unwrap_or("")
    }

    pub(crate) fn is_text_only(&self) -> bool {
        !self.has_own_attachment()
            && self
                .reply_to_message
                .as_ref()
                .is_none_or(|reply| reply.sticker.is_none())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForumTopicEdited {
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_custom_emoji_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForumTopicCreated {
    pub name: String,
    pub icon_color: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_custom_emoji_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_name_implicit: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplyMessage {
    pub message_id: i64,
    pub from: Option<User>,
    pub text: Option<String>,
    pub caption: Option<String>,
    pub sticker: Option<Sticker>,
}
impl ReplyMessage {
    pub fn quoted_text(&self) -> Option<&str> {
        self.text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .or_else(|| {
                self.caption
                    .as_deref()
                    .filter(|text| !text.trim().is_empty())
            })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallbackQuery {
    pub id: String,
    pub from: User,
    pub message: Option<Message>,
    pub data: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: i64,
    pub is_bot: bool,
    #[allow(dead_code)]
    pub first_name: String,
    pub username: Option<String>,
    pub has_topics_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_main_web_app: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chat {
    pub id: i64,
    #[serde(rename = "type")]
    pub kind: String,
    pub is_forum: Option<bool>,
    pub username: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhotoSize {
    pub file_id: String,
    pub width: i64,
    pub height: i64,
    pub file_size: Option<i64>,
}

/// Telegram sticker metadata retained in the durable incoming-message journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sticker {
    pub file_id: String,
    pub file_unique_id: String,
    #[serde(rename = "type")]
    pub sticker_type: String,
    pub width: i64,
    pub height: i64,
    pub is_animated: bool,
    pub is_video: bool,
    pub thumbnail: Option<PhotoSize>,
    pub emoji: Option<String>,
    pub set_name: Option<String>,
    pub file_size: Option<u64>,
}

impl Sticker {
    /// Select the full static image or a still preview of an animation/video.
    pub fn image_file_id(&self) -> Option<&str> {
        if self.is_animated || self.is_video {
            self.thumbnail
                .as_ref()
                .map(|thumbnail| thumbnail.file_id.as_str())
        } else {
            Some(self.file_id.as_str())
        }
        .filter(|file_id| !file_id.is_empty())
    }

    /// Describe the source format independently of Telegram's sticker type.
    pub fn format_label(&self) -> &'static str {
        if self.is_video {
            "video"
        } else if self.is_animated {
            "animated"
        } else {
            "static"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Audio {
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Voice {
    pub file_id: String,
    pub mime_type: Option<String>,
    /// Telegram's declared clip length in seconds; absent in retained
    /// originals from before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Video {
    pub file_id: String,
    pub file_name: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct File {
    pub file_path: Option<String>,
    pub file_size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForumTopic {
    pub message_thread_id: i64,
    pub name: String,
    pub icon_color: Option<i64>,
    pub icon_custom_emoji_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TopicIconSticker {
    pub emoji: Option<String>,
    pub custom_emoji_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotCommand {
    pub command: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ReplyParameters {
    pub message_id: i64,
    pub allow_sending_without_reply: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SendMessage {
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_thread_id: Option<i64>,
    pub text: String,
    pub parse_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_preview_options: Option<LinkPreviewOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_markup: Option<InlineKeyboardMarkup>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_parameters: Option<ReplyParameters>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EditMessageText {
    pub chat_id: i64,
    pub message_id: i64,
    pub text: String,
    pub parse_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link_preview_options: Option<LinkPreviewOptions>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_markup: Option<InlineKeyboardMarkup>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SendMessageDraft {
    pub chat_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_thread_id: Option<i64>,
    pub draft_id: i64,
    pub text: String,
    pub parse_mode: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct InlineKeyboardMarkup {
    pub inline_keyboard: Vec<Vec<InlineKeyboardButton>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InlineKeyboardButton {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkPreviewOptions {
    pub is_disabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatAction {
    Typing,
    UploadPhoto,
    UploadDocument,
    UploadVideo,
    UploadAudio,
}

impl ChatAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Typing => "typing",
            Self::UploadPhoto => "upload_photo",
            Self::UploadDocument => "upload_document",
            Self::UploadVideo => "upload_video",
            Self::UploadAudio => "upload_audio",
        }
    }
}

impl SendMessage {
    pub fn html(chat_id: i64, thread_id: Option<i64>, text: String) -> Self {
        Self {
            chat_id,
            message_thread_id: thread_id,
            text,
            parse_mode: "HTML".to_string(),
            link_preview_options: Some(LinkPreviewOptions { is_disabled: true }),
            reply_markup: None,
            reply_parameters: None,
        }
    }
}

impl EditMessageText {
    pub fn html(chat_id: i64, message_id: i64, text: String) -> Self {
        Self {
            chat_id,
            message_id,
            text,
            parse_mode: "HTML".to_string(),
            link_preview_options: Some(LinkPreviewOptions { is_disabled: true }),
            reply_markup: None,
        }
    }
}

impl SendMessageDraft {
    pub fn html(chat_id: i64, thread_id: Option<i64>, draft_id: i64, text: String) -> Self {
        Self {
            chat_id,
            message_thread_id: thread_id,
            draft_id,
            text,
            parse_mode: "HTML".to_string(),
        }
    }
}

pub fn normalize_command(text: &str, bot_username: Option<&str>) -> Option<(String, String)> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }
    let mut split = trimmed.splitn(2, char::is_whitespace);
    let raw_command = split.next()?.trim();
    let args = split.next().unwrap_or("").trim().to_string();
    let command_without_slash = raw_command.trim_start_matches('/');
    let (name, mention) = command_without_slash
        .split_once('@')
        .unwrap_or((command_without_slash, ""));
    if !mention.is_empty() {
        let expected = bot_username.unwrap_or_default();
        if !expected.is_empty() && !mention.eq_ignore_ascii_case(expected) {
            return None;
        }
    }
    Some((format!("/{}", name.to_lowercase()), args))
}

pub fn is_foreign_bot_command(text: &str, bot_username: Option<&str>) -> bool {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return false;
    }
    let raw_command = trimmed.split_whitespace().next().unwrap_or_default().trim();
    let command_without_slash = raw_command.trim_start_matches('/');
    let Some((_, mention)) = command_without_slash.split_once('@') else {
        return false;
    };
    let expected = bot_username.unwrap_or_default();
    !mention.is_empty() && !expected.is_empty() && !mention.eq_ignore_ascii_case(expected)
}

pub fn preferred_image_file_id(message: &Message) -> Option<&str> {
    if let Some(document) = &message.document {
        if document
            .mime_type
            .as_deref()
            .unwrap_or_default()
            .starts_with("image/")
        {
            return Some(document.file_id.as_str());
        }
    }

    message
        .photo
        .iter()
        .max_by_key(|size| size.file_size.unwrap_or(size.width * size.height))
        .map(|photo| photo.file_id.as_str())
}

#[cfg(test)]
mod sticker_tests {
    use super::*;

    #[test]
    fn a_quote_is_kept_where_the_reply_does_not_carry_it() {
        let polled = |reply: serde_json::Value, quote: Option<&str>| {
            let mut message = serde_json::json!({"message_id":12,"chat":{"id":100,"type":"private"},
                "text":"This","reply_to_message":reply});
            if let Some(part) = quote {
                message["quote"] = serde_json::json!({"text":part,"position":0});
            }
            let raw = serde_json::json!({"update_id":12,"message":message});
            let kept = serde_json::to_string(&Update::from_poll(raw).unwrap()).unwrap();
            Update::from_journal(&kept, None).unwrap().quoted
        };
        let some = |text: &str| Some(text.to_owned());
        let text = serde_json::json!({"message_id":11,"text":"Red or blue"});
        assert_eq!(polled(text.clone(), None), None);
        assert_eq!(polled(text, Some("or")), some("or"));
        let file = serde_json::json!({"message_id":11,"caption":"Read it",
            "document":{"file_id":"d","file_name":"a.pdf"}});
        assert_eq!(polled(file, None), some("[document a.pdf] Read it"));
        let photo = serde_json::json!({"message_id":11,"photo":[{"file_id":"p"}]});
        assert_eq!(polled(photo, None), some("[photo]"));
        let topic = serde_json::json!({"message_id":11,"photo":[],
            "forum_topic_created":{"name":"T","icon_color":1}});
        assert_eq!(polled(topic, None), None);
    }

    #[test]
    fn preserves_direct_and_quoted_stickers_in_serialized_updates() {
        let sticker = serde_json::json!({
            "file_id":"static", "file_unique_id":"unique-static", "type":"regular",
            "width":512, "height":512, "is_animated":false, "is_video":false,
            "emoji":"💛", "set_name":"Fixture", "file_size":128,
            "thumbnail":{"file_id":"preview", "width":128, "height":128}
        });
        let value = serde_json::json!({"update_id":12,"message":{
            "message_id":12,"chat":{"id":100,"type":"private"},
            "sticker":sticker,"reply_to_message":{"message_id":11,"sticker":sticker}
        }});
        let update: Update = serde_json::from_value(value).unwrap();
        let message = update.message.as_ref().unwrap();
        assert_eq!(
            message.sticker.as_ref().unwrap().image_file_id(),
            Some("static")
        );
        assert_eq!(
            message
                .reply_to_message
                .as_ref()
                .unwrap()
                .sticker
                .as_ref()
                .unwrap()
                .emoji
                .as_deref(),
            Some("💛")
        );
        let journal = serde_json::to_value(&update).unwrap();
        for source in [
            &journal["message"]["sticker"],
            &journal["message"]["reply_to_message"]["sticker"],
        ] {
            assert_eq!(source["file_unique_id"], "unique-static");
            assert_eq!(source["set_name"], "Fixture");
            assert_eq!(source["thumbnail"]["file_id"], "preview");
            assert_eq!(source["file_size"], 128);
        }
    }

    #[test]
    fn animations_and_videos_select_only_a_still_preview() {
        for format in ["animated", "video"] {
            let mut sticker: Sticker = serde_json::from_value(serde_json::json!({
                "file_id":"motion", "file_unique_id":"unique-motion", "type":"regular",
                "width":512, "height":512, "is_animated":format=="animated", "is_video":format=="video",
                "thumbnail":{"file_id":"preview", "width":128, "height":128}
            })).unwrap();
            assert_eq!(sticker.image_file_id(), Some("preview"));
            assert_eq!(sticker.format_label(), format);
            sticker.thumbnail = None;
            assert_eq!(sticker.image_file_id(), None);
        }
    }
}

#[cfg(test)]
mod rate_limit_tests {
    use super::*;

    #[test]
    fn outbound_limiter_spaces_group_messages() {
        let mut state = OutboundLimiterState::default();
        let now = Instant::now();

        let first = state.acquire(-100123, now);
        let second = state.acquire(-100123, now);

        assert_eq!(first, Ok(()));
        assert_eq!(
            second.unwrap_err().duration_since(now),
            Duration::from_millis(TELEGRAM_GROUP_OUTBOUND_INTERVAL_MS)
        );
    }

    #[test]
    fn outbound_limiter_spaces_private_messages() {
        let mut state = OutboundLimiterState::default();
        let now = Instant::now();

        let first = state.acquire(123, now);
        let second = state.acquire(123, now);

        assert_eq!(first, Ok(()));
        assert_eq!(
            second.unwrap_err().duration_since(now),
            Duration::from_millis(TELEGRAM_PRIVATE_OUTBOUND_INTERVAL_MS)
        );
    }

    #[test]
    fn outbound_limiter_applies_global_spacing_between_chats() {
        let mut state = OutboundLimiterState::default();
        let now = Instant::now();

        let first = state.acquire(1, now);
        let second = state.acquire(2, now);

        assert_eq!(first, Ok(()));
        assert_eq!(
            second.unwrap_err().duration_since(now),
            Duration::from_millis(TELEGRAM_GLOBAL_OUTBOUND_INTERVAL_MS)
        );
    }

    #[test]
    fn outbound_limiter_extends_chat_after_retry_after() {
        let mut state = OutboundLimiterState::default();
        let now = Instant::now();
        state.backoff(-100123, now, 7);

        let next = state.acquire(-100123, now);

        assert_eq!(
            next.unwrap_err().duration_since(now),
            Duration::from_secs(8)
        );
    }

    #[test]
    fn outbound_limiter_rechecks_backoff_after_waiting() {
        let mut state = OutboundLimiterState::default();
        let now = Instant::now();

        assert_eq!(state.acquire(-100123, now), Ok(()));
        let queued_at = state.acquire(-100123, now).unwrap_err();
        state.backoff(-100123, now, 7);

        assert_eq!(
            queued_at.duration_since(now),
            Duration::from_millis(TELEGRAM_GROUP_OUTBOUND_INTERVAL_MS)
        );
        assert_eq!(
            state
                .acquire(-100123, queued_at)
                .unwrap_err()
                .duration_since(now),
            Duration::from_secs(8)
        );
    }

    #[test]
    fn send_message_draft_payload_includes_draft_id() {
        let payload = SendMessageDraft::html(42, Some(7), 123, "partial".to_string());
        let value = serde_json::to_value(payload).unwrap();

        assert_eq!(value["chat_id"], 42);
        assert_eq!(value["message_thread_id"], 7);
        assert_eq!(value["draft_id"], 123);
        assert_eq!(value["text"], "partial");
        assert_eq!(value["parse_mode"], "HTML");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn serve_api(
        replies: Vec<(u16, serde_json::Value)>,
    ) -> (
        String,
        std::thread::JoinHandle<Vec<(String, serde_json::Value)>>,
    ) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let worker = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, value) in replies {
                // The deadline only bounds a missing request: accept returns as
                // soon as the client connects. A parallel `cargo test` on a
                // loaded CI runner can take several seconds between requests
                // of one journey, so keep the bound well above that.
                let deadline = Instant::now() + Duration::from_secs(60);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < deadline, "missing HTTP request");
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("test HTTP accept: {error}"),
                    }
                };
                // macOS inherits the listener's nonblocking flag on accepted sockets.
                // The fixture uses bounded blocking reads on every supported platform.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(30)))
                    .unwrap();
                let mut bytes = Vec::new();
                let split = loop {
                    let mut byte = [0u8; 1];
                    stream.read_exact(&mut byte).unwrap();
                    bytes.push(byte[0]);
                    if bytes.ends_with(b"\r\n\r\n") {
                        break bytes.len();
                    }
                };
                let header = String::from_utf8(bytes).unwrap();
                let length: usize = header
                    .lines()
                    .find_map(|line| {
                        let (key, val) = line.split_once(':')?;
                        key.eq_ignore_ascii_case("content-length")
                            .then(|| val.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                assert!(length <= 8192);
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                assert_eq!(split, header.len());
                requests.push((
                    header.lines().next().unwrap().to_string(),
                    if body.is_empty() || header.contains("multipart/form-data") {
                        serde_json::Value::Null
                    } else {
                        serde_json::from_slice(&body).unwrap()
                    },
                ));
                let body = value.to_string();
                write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            requests
        });
        (address, worker)
    }

    /// #Perillas and #Refactor are two topics of the same private chat. A
    /// Telegram client shows the bot's next message where a live draft was,
    /// in the topic being read; a Refactor reply sent while #Perillas showed
    /// its draft appeared in #Perillas (2026-12-13). A message for another
    /// topic now waits until the draft's own topic gets its message.
    #[tokio::test]
    async fn a_reply_for_another_topic_never_lands_on_a_live_draft() {
        const CHAT: i64 = 160773344;
        const PERILLAS: i64 = 459122;
        const REFACTOR: i64 = 444167;
        let message = |id: i64, thread: i64| {
            serde_json::json!({"ok":true,"result":{"message_id":id,"date":0,
                "chat":{"id":CHAT,"type":"private"},"message_thread_id":thread}})
        };
        let (api, server) = serve_api(vec![
            (200, serde_json::json!({"ok":true,"result":true})),
            (200, message(2, PERILLAS)),
            (200, message(3, REFACTOR)),
        ]);
        let client = TelegramClient::new("synthetic-token".into(), api);
        assert!(
            client
                .send_message_draft(SendMessageDraft::html(
                    CHAT,
                    Some(PERILLAS),
                    7,
                    "Working…".into()
                ))
                .await
                .unwrap()
        );
        // Another topic's draft is refused while #Perillas holds the preview.
        assert!(
            !client
                .send_message_draft(SendMessageDraft::html(
                    CHAT,
                    Some(REFACTOR),
                    8,
                    "Refactor".into()
                ))
                .await
                .unwrap()
        );
        let refactor = tokio::spawn({
            let client = client.clone();
            async move {
                client
                    .send_message(SendMessage::html(
                        CHAT,
                        Some(REFACTOR),
                        "Refactor reply".into(),
                    ))
                    .await
            }
        });
        // Past the private chat's outbound spacing: still held by the draft.
        sleep(Duration::from_millis(1500)).await;
        assert!(
            !refactor.is_finished(),
            "Refactor's reply was sent over #Perillas's draft"
        );
        // A held cross-topic message keeps #Perillas's draft from being renewed.
        assert!(
            !client
                .send_message_draft(SendMessageDraft::html(
                    CHAT,
                    Some(PERILLAS),
                    7,
                    "more".into()
                ))
                .await
                .unwrap()
        );
        client
            .send_message(SendMessage::html(
                CHAT,
                Some(PERILLAS),
                "Perillas answer".into(),
            ))
            .await
            .unwrap();
        let sent = tokio::time::timeout(Duration::from_secs(10), refactor)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(sent.message_thread_id, Some(REFACTOR));
        let requests = server.join().unwrap();
        let order: Vec<_> = requests
            .iter()
            .map(|(line, body)| {
                (
                    line.split('/')
                        .nth(2)
                        .unwrap()
                        .split(' ')
                        .next()
                        .unwrap()
                        .to_string(),
                    body["message_thread_id"].as_i64(),
                )
            })
            .collect();
        assert_eq!(
            order,
            [
                ("sendMessageDraft".to_string(), Some(PERILLAS)),
                ("sendMessage".to_string(), Some(PERILLAS)),
                ("sendMessage".to_string(), Some(REFACTOR)),
            ]
        );
    }

    /// A draft whose turn never sends its message still releases other topics
    /// once Telegram has dropped it, and is not renewed while they wait.
    #[tokio::test]
    async fn a_waiting_topic_is_released_when_the_draft_expires() {
        let limiter = Arc::new(OutboundRateLimiter::default());
        let shown = Instant::now() - TELEGRAM_DRAFT_LIFETIME + Duration::from_millis(400);
        assert!(limiter.admit_draft(100, Some(1), shown));
        // The same topic's message does not wait; it ends the preview.
        limiter.settle_drafts(100, Some(1)).await;
        assert!(limiter.admit_draft(100, Some(1), shown));
        let waiting = tokio::spawn({
            let limiter = limiter.clone();
            async move { limiter.settle_drafts(100, Some(2)).await }
        });
        sleep(Duration::from_millis(100)).await;
        assert!(!waiting.is_finished());
        assert!(!limiter.admit_draft(100, Some(1), Instant::now()));
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .unwrap();
        // Other chats and topic-less private chats are independent.
        assert!(limiter.admit_draft(100, Some(2), Instant::now()));
        assert!(limiter.admit_draft(200, None, Instant::now()));
        limiter.settle_drafts(200, Some(0)).await;
        assert!(creates_message("sendPhoto") && creates_message("copyMessage"));
        assert!(!creates_message("sendMessageDraft") && !creates_message("sendChatAction"));
        assert!(!creates_message("editMessageText"));
    }

    #[tokio::test]
    async fn scoped_publication_rechecks_after_cooldown_for_text_edits_drafts_and_uploads() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let artifact = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(artifact.path(), "retained artifact").unwrap();
        for variant in 0..4 {
            let selected = Arc::new(AtomicBool::new(true));
            let allowed = selected.clone();
            let client = TelegramClient::new("synthetic-token".into(), api.clone())
                .with_publication_guard(move || Ok(allowed.load(Ordering::SeqCst)));
            client.outbound.backoff(100, 1).await;
            let send = async {
                match variant {
                    0 => client
                        .send_message(SendMessage::html(100, Some(7), "retained text".into()))
                        .await
                        .map(|_| ()),
                    1 => client
                        .edit_message_text(EditMessageText::html(100, 10, "retained edit".into()))
                        .await
                        .map(|_| ()),
                    2 => client
                        .send_message_draft(SendMessageDraft::html(
                            100,
                            Some(7),
                            2,
                            "retained draft".into(),
                        ))
                        .await
                        .map(|_| ()),
                    _ => client
                        .send_document(100, Some(7), artifact.path(), "artifact.txt", None)
                        .await
                        .map(|_| ()),
                }
            };
            tokio::pin!(send);
            tokio::select! {
                result = &mut send => panic!("publication did not wait for cooldown: {result:?}"),
                _ = sleep(Duration::from_millis(30)) => {}
            }
            selected.store(false, Ordering::SeqCst);
            assert!(send.await.unwrap_err().is::<PublicationRetired>());
            assert!(
                matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
            );
            assert_eq!(
                std::fs::read_to_string(artifact.path()).unwrap(),
                "retained artifact"
            );
        }
    }

    #[tokio::test]
    async fn attachment_download_is_atomic_and_preserves_existing_files() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let responses = [
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\n3\r\ndef\r\n0\r\n\r\n",
                "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial",
                "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nnew",
            ];
            for response in responses {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut headers = Vec::new();
                loop {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    headers.push(byte[0]);
                    if headers.ends_with(b"\r\n\r\n") {
                        break;
                    }
                }
                assert!(
                    String::from_utf8(headers)
                        .unwrap()
                        .starts_with("GET /file/botsynthetic-token/audio/clip.m4a ")
                );
                socket.write_all(response.as_bytes()).unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("clip.m4a");
        let client = TelegramClient::new("synthetic-token".to_string(), base);
        client
            .download_file("audio/clip.m4a", &destination, None)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"abcdef");
        let failed = dir.path().join("failed.m4a");
        let error = client
            .download_file("audio/clip.m4a", &failed, None)
            .await
            .unwrap_err();
        assert!(!format!("{error:?}").contains("synthetic-token"));
        assert!(!failed.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert!(
            client
                .download_file("audio/clip.m4a", &destination, None)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&destination).unwrap(), b"abcdef");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        server.join().unwrap();
        let error = client
            .download_file("audio/clip.m4a", &failed, None)
            .await
            .unwrap_err();
        assert!(!format!("{error:?}").contains("synthetic-token"));
    }

    #[tokio::test]
    async fn bounded_transfer_rejects_metadata_and_chunked_overflow_without_publication() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for response in [
                "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabcdef",
                "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\n3\r\ndef\r\n0\r\n\r\n",
            ] {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut header = vec![];
                while !header.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    header.push(byte[0]);
                }
                socket.write_all(response.as_bytes()).unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("never-published");
        let client = TelegramClient::new("synthetic-token".into(), base);
        for _ in 0..2 {
            let error = client
                .download_file_limited("voice/clip", &target, None, 4)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("transfer limit"));
            assert!(!format!("{error:?}").contains("synthetic-token"));
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
        server.join().unwrap();
        let unavailable =
            TelegramClient::new("synthetic-token".into(), "http://127.0.0.1:1".into());
        assert!(
            unavailable
                .download_file_limited("voice/clip", &target, Some(5), 4)
                .await
                .unwrap_err()
                .to_string()
                .contains("transfer limit")
        );
    }

    #[tokio::test]
    async fn timed_out_download_never_publishes_partial_file() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut data = [0; 4096];
            let _ = socket.read(&mut data);
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\npartial",
                )
                .unwrap();
            std::thread::sleep(Duration::from_millis(200));
        });
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("audio");
        let client = TelegramClient::new("synthetic-token".into(), base);
        let error = client
            .download_file_with_timeout("audio/clip", &target, None, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(!format!("{error:?}").contains("synthetic-token"));
        assert!(!target.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        server.join().unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn trusted_local_storage_copies_large_files_and_rejects_escapes() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let storage = root.join("storage");
        std::fs::create_dir(&storage).unwrap();
        let source = storage.join("large.ogg");
        let bytes = vec![0x5au8; 21 * 1024 * 1024];
        std::fs::write(&source, &bytes).unwrap();
        let target = root.join("received.ogg");
        let client = TelegramClient::new("synthetic-token".into(), "http://127.0.0.1:1".into())
            .with_local_file_root(Some(storage.clone()))
            .unwrap();
        client
            .download_file(source.to_str().unwrap(), &target, Some(bytes.len() as u64))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), bytes);
        assert!(
            client
                .download_file(source.to_str().unwrap(), &target, None)
                .await
                .is_err()
        );
        let failed = root.join("failed");
        assert!(
            client
                .download_file_limited(source.to_str().unwrap(), &failed, None, 20 * 1024 * 1024)
                .await
                .unwrap_err()
                .to_string()
                .contains("transfer limit")
        );
        assert!(!failed.exists());
        assert!(
            client
                .download_file(source.to_str().unwrap(), &failed, Some(1))
                .await
                .is_err()
        );
        let outside = root.join("secret");
        std::fs::write(&outside, b"secret").unwrap();
        symlink(&outside, storage.join("link")).unwrap();
        symlink(&root, storage.join("directory-link")).unwrap();
        std::fs::create_dir(storage.join("sub")).unwrap();
        for path in [
            outside,
            storage.join("link"),
            storage.join("directory-link/secret"),
            storage.join("sub/../../secret"),
            storage.join("sub/../large.ogg"),
        ] {
            assert!(
                client
                    .download_file(path.to_str().unwrap(), &failed, None)
                    .await
                    .is_err()
            );
            assert!(!failed.exists());
        }
        let alias = root.join("alias");
        symlink(&storage, &alias).unwrap();
        assert!(
            TelegramClient::new("token".into(), "http://127.0.0.1:1".into())
                .with_local_file_root(Some(alias))
                .is_err()
        );
        assert!(
            TelegramClient::new("token".into(), "https://api.telegram.org".into())
                .with_local_file_root(Some(storage))
                .is_err()
        );
        assert!(
            TelegramClient::new("token".into(), "http://127.0.0.1:1".into())
                .with_local_file_root(Some(std::path::PathBuf::from("/")))
                .is_err()
        );
    }

    #[tokio::test]
    async fn attachment_paths_never_authorize_local_reads_or_traversal() {
        let client = TelegramClient::new(
            "synthetic-token".to_string(),
            "http://127.0.0.1:1".to_string(),
        );
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("output");
        for path in [
            "/etc/passwd",
            "../secret",
            "audio/../secret",
            "audio//clip",
            "audio\\clip",
        ] {
            let error = client.download_file(path, &target, None).await.unwrap_err();
            assert!(error.to_string().contains("unsupported Telegram file path"));
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn actual_api_and_network_failures_never_expose_the_token() {
        let token = "synthetic-secret-token";
        let (api, server) = serve_api(vec![(
            400,
            serde_json::json!({
                "ok": false, "description": format!("reflected bot{token}")
            }),
        )]);
        let client = TelegramClient::new(token.to_string(), api.clone());
        let error = client.get_me().await.unwrap_err();
        assert!(!format!("{error:#}").contains(token));
        assert!(format!("{error:#}").contains("[redacted]"));
        assert!(server.join().unwrap()[0].0.contains("/getMe"));
        let error = client.get_me().await.unwrap_err();
        assert!(!format!("{error:#}").contains(token));
        assert!(!format!("{error:?}").contains(token));
    }

    #[tokio::test]
    async fn malformed_success_decoding_never_retains_a_reflected_token() {
        let token = "synthetic-secret-token";
        let (api, server) = serve_api(vec![
            (200, serde_json::json!({"ok":true,"result":token})),
            (200, serde_json::json!({"ok":true,"result":token})),
        ]);
        let client = TelegramClient::new(token.to_string(), api);
        let error = client.get_me().await.unwrap_err();
        assert!(!format!("{error:#}").contains(token));
        assert!(!format!("{error:?}").contains(token));
        assert!(error.to_string().contains("getMe JSON decode failed"));
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), "synthetic upload").unwrap();
        let error = client
            .send_document(100, Some(7), file.path(), "fixture.txt", None)
            .await
            .unwrap_err();
        assert!(!format!("{error:#}").contains(token));
        assert!(!format!("{error:?}").contains(token));
        assert!(
            error
                .to_string()
                .contains("sendDocument JSON decode failed")
        );
        let requests = server.join().unwrap();
        assert!(requests[1].0.contains("/sendDocument"));
    }

    #[test]
    fn detects_foreign_bot_command_mentions() {
        assert!(is_foreign_bot_command(
            "/status@other_bot",
            Some("telecodex_bot")
        ));
        assert!(!is_foreign_bot_command(
            "/status@telecodex_bot",
            Some("telecodex_bot")
        ));
        assert!(!is_foreign_bot_command("/status", Some("telecodex_bot")));
    }
}

#[cfg(test)]
mod forwarded_update_tests {
    use super::*;

    #[test]
    fn bot_api_forward_provenance_survives_journaling_without_human_authority() {
        let origin = serde_json::json!({
            "type":"hidden_user", "date":1, "sender_user_name":"Original author"
        });
        let mut raw = serde_json::json!({
            "update_id":42,
            "message":{
                "message_id":143, "message_thread_id":7,
                "chat":{"id":100,"type":"private"},
                "from":{"id":100,"is_bot":false,"first_name":"Topic owner"},
                "text":"/goal clear",
                "forward_origin":origin,
            }
        });
        let input = Update::from_poll(raw.clone()).unwrap();
        assert!(!input.direct_human_text && !input.direct_human_attachment);
        let restored = Update::from_journal(&serde_json::to_string(&input).unwrap(), None).unwrap();
        assert_eq!(restored.forwarded_origin, Some(origin));
        assert_eq!(
            restored.message.unwrap().text.as_deref(),
            Some("/goal clear")
        );
        assert!(!restored.direct_human_text && !restored.direct_human_attachment);

        raw["message"]["is_automatic_forward"] = serde_json::json!(true);
        let automatic = Update::from_poll(raw).unwrap();
        assert!(automatic.forwarded_origin.is_none());
        assert!(!automatic.direct_human_text);
    }
}

#[cfg(test)]
mod disabled_adapter_tests {
    use super::*;
    #[tokio::test]
    async fn disabled_transport_cannot_be_reenabled_by_a_publication_guard() {
        let client = TelegramClient::disabled().with_publication_guard(|| Ok(true));
        let error = client.get_me().await.unwrap_err();
        assert!(error.to_string().contains("Telegram adapter disabled"));
        let error = client
            .send_message(SendMessage::html(100, None, "No fabricated receipt".into()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Telegram adapter disabled"));
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("input.dat");
        assert!(
            client
                .download_file("file.dat", &target, None)
                .await
                .is_err()
        );
        assert!(!target.exists());
        // No reservation callback may run: zero network operations means known
        // unsent, not an uncertain attempt or consumed publication receipt.
        assert!(
            client
                .send_message_checked::<_, ()>(100, None, || panic!("reserved disabled message"))
                .await
                .is_err()
        );
        assert!(
            client
                .create_forum_topic_checked(100, "Disabled", || panic!("reserved disabled topic"))
                .await
                .is_err()
        );
        assert!(
            client
                .send_file_bytes_checked(
                    100,
                    None,
                    "document",
                    vec![],
                    "file",
                    None,
                    None,
                    || panic!("reserved disabled file")
                )
                .await
                .is_err()
        );
    }
}
