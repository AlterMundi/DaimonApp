//! Telegram as a client of the Gateway (#1787): takes what the conversations
//! owe the person with `delivery.next`, shows it, and answers for each thing.
//!
//! The conversation decides what is said, in which order and at what pace.
//! Here is only how Telegram shows it.
use super::{GATEWAY_CLIENT_API, projection::UploadKind, watch::Round};
use crate::telegram::{NotSubmitted, TelegramClient, TelegramError, answering};
use anyhow::{Context, Result, bail};
use daimon_client::delivery::{
    Close, Failed, File, Item, Message, Next, Open, Outcome, REPLACED, Reads, Receipt, Said, Stage,
    Words, operation,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    convert::Infallible,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{task::JoinSet, time::sleep};

const CLIENT: &str = "telegram";
/// How long the Gateway may keep a request for the next item.
const ASK: Duration = Duration::from_secs(15);
/// The pause before asking again a Gateway that did not answer.
const AGAIN: Duration = Duration::from_secs(1);
/// The longest of those pauses: each one is twice the one before.
const AGAIN_AT_MOST: Duration = Duration::from_secs(30);
/// The longest a stop takes to leave its word at the Gateway.
const GOODBYE: Duration = Duration::from_millis(250);
/// Items shown at a time, each of its own conversation.
const AT_ONCE: usize = 16;
/// How long the ones in hand are waited for at a stop.
const FINISH: Duration = Duration::from_secs(20);
/// The largest picture Telegram takes as a photo; a larger one is a document.
const MAX_PHOTO: u64 = 10_000_000;

/// What the Gateway did not take, with nothing done.
#[derive(Debug)]
struct Refused(String);

/// The pauses while the Gateway gives none, and whether that was said.
#[derive(Default)]
struct Silence(u32);

impl Silence {
    /// Waits after a failure, longer each time. It is said once for each silence.
    async fn wait(&mut self, error: &anyhow::Error) {
        if self.0 == 0 {
            tracing::warn!("The Gateway gives no deliveries now: {error:#}");
        }
        sleep(pause(self.0)).await;
        self.0 += 1;
    }
}

/// The pause after so many failures in a row.
fn pause(times: u32) -> Duration {
    (AGAIN * 2_u32.saturating_pow(times.min(5))).min(AGAIN_AT_MOST)
}

impl std::fmt::Display for Refused {
    fn fmt(&self, output: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            output,
            "The Gateway refused a delivery operation: {}",
            self.0
        )
    }
}

impl std::error::Error for Refused {}

/// The numbers of what this run has and has not answered for.
type InHand = Arc<Mutex<BTreeSet<u64>>>;

pub(crate) struct Receiver {
    socket: PathBuf,
    client: TelegramClient,
    run: String,
    in_hand: InHand,
    shown: JoinSet<()>,
    /// The Gateway knows of this run.
    known: bool,
    round: Round,
}

impl Receiver {
    pub(crate) fn new(socket: &Path, client: &TelegramClient) -> Self {
        Self {
            socket: socket.into(),
            client: client.clone(),
            run: uuid::Uuid::now_v7().to_string(),
            in_hand: InHand::default(),
            shown: JoinSet::new(),
            known: false,
            round: Round::new(),
        }
    }

    /// Whether it goes round, for the service manager.
    pub(super) fn round(&self) -> Round {
        self.round.clone()
    }

    #[cfg(test)]
    pub(crate) fn run_id(&self) -> &str {
        &self.run
    }

    /// Takes and shows. It never ends by itself: it runs beside what brings
    /// the messages of the people, and no failure here may end that.
    ///
    /// A Gateway of a release that has no deliveries refuses, and so does one
    /// that does not know this run: it is told again who this is. A run whose
    /// place another one took rests.
    pub(crate) async fn run(&mut self) -> Infallible {
        let mut silence = Silence::default();
        loop {
            self.round.again();
            match self.open().await {
                Ok(()) => self.known = true,
                Err(error) => {
                    silence.wait(&error).await;
                    continue;
                }
            }
            let refused = self.take(&mut silence).await;
            if refused.0 == REPLACED {
                self.round.rests();
                tracing::error!("Another run takes the deliveries of Telegram: this one rests");
                return std::future::pending().await;
            }
            silence.wait(&refused.into()).await;
        }
    }

    /// Takes and shows until the Gateway refuses this run.
    async fn take(&mut self, silence: &mut Silence) -> Refused {
        loop {
            while self.shown.len() >= AT_ONCE {
                self.shown.join_next().await;
            }
            while self.shown.try_join_next().is_some() {}
            self.round.again();
            let item = match self.next().await {
                Ok(item) => {
                    *silence = Silence::default();
                    let Some(item) = item else { continue };
                    item
                }
                Err(error) => match error.downcast::<Refused>() {
                    Ok(refused) => return refused,
                    Err(error) => {
                        silence.wait(&error).await;
                        continue;
                    }
                },
            };
            let number = item.number;
            // Before it is asked for the next one, which says what is in hand.
            self.hands(|hands| hands.insert(number));
            let (client, socket, run) =
                (self.client.clone(), self.socket.clone(), self.run.clone());
            let in_hand = self.in_hand.clone();
            self.shown.spawn(async move {
                let outcome = show(&client, &item).await;
                if item.answered {
                    answer(&socket, run, &item, outcome).await;
                }
                in_hand
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&number);
            });
        }
    }

    /// At a stop: what is in hand is shown and answered for, so that none of
    /// it is uncertain.
    pub(crate) async fn finish(&mut self) {
        let all = async { while self.shown.join_next().await.is_some() {} };
        if tokio::time::timeout(FINISH, all).await.is_err() {
            tracing::warn!("Deliveries in hand at the stop have no answer");
        }
        if !self.known {
            return;
        }
        // One that was on its way here goes to the next run. The word is left
        // in the socket, where the Gateway reads it also with this process
        // gone: nobody waits for its answer.
        let close = Close {
            client: CLIENT.into(),
            run: self.run.clone(),
            in_hand: self.hands(|hands| hands.iter().copied().collect()),
        };
        let said = async {
            let request = framed(operation::CLOSE, &close)?;
            crate::control_client::leave(&self.socket, &request).await
        };
        if !matches!(tokio::time::timeout(GOODBYE, said).await, Ok(Ok(()))) {
            tracing::warn!("The Gateway was not told that deliveries stop here");
        }
    }

    fn hands<R>(&self, f: impl FnOnce(&mut BTreeSet<u64>) -> R) -> R {
        f(&mut self
            .in_hand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    async fn open(&self) -> Result<()> {
        let open = Open {
            client: CLIENT.into(),
            run: self.run.clone(),
            kinds: Said::KINDS.map(String::from).to_vec(),
        };
        ask(&self.socket, operation::OPEN, &open).await.map(|_| ())
    }

    async fn next(&self) -> Result<Option<Item>> {
        let next = Next {
            client: CLIENT.into(),
            run: self.run.clone(),
            in_hand: self.hands(|hands| hands.iter().copied().collect()),
            wait_ms: ASK.as_millis() as u64,
        };
        let mut answer = ask(&self.socket, operation::NEXT, &next).await?;
        serde_json::from_value(answer["item"].take()).context("A delivery that cannot be read")
    }
}

fn framed(operation: &str, body: &impl serde::Serialize) -> Result<Value> {
    let mut frame = serde_json::to_value(body)?;
    frame["api"] = json!(GATEWAY_CLIENT_API);
    frame["operation"] = json!(operation);
    Ok(json!({"gateway_client": frame}))
}

async fn ask(socket: &Path, operation: &str, body: &impl serde::Serialize) -> Result<Value> {
    let answer = crate::control_client::request(socket, framed(operation, body)?).await?;
    if answer["schema"] != GATEWAY_CLIENT_API {
        bail!("The Gateway did not answer a delivery operation");
    }
    if answer["ok"] != true {
        let reason = answer["reason"].as_str().unwrap_or("unspecified");
        if reason == "unavailable" {
            bail!("The Gateway cannot serve deliveries now");
        }
        return Err(Refused(reason.into()).into());
    }
    Ok(answer)
}

/// Says what became of an item until the Gateway has it: it is in this hand
/// meanwhile. A Gateway of an earlier release refuses the word; the next one
/// takes it, and never gives again what was shown.
async fn answer(socket: &Path, run: String, item: &Item, outcome: Outcome) {
    let receipt = Receipt {
        client: CLIENT.into(),
        run,
        number: item.number,
        outcome,
    };
    let mut times = 0_u32;
    loop {
        match ask(socket, operation::RECEIPT, &receipt).await {
            Ok(answer) => {
                if answer["recorded"] != true {
                    tracing::warn!(id = %item.id, "The answer for a delivery came late");
                }
                return;
            }
            Err(error) => {
                if times == 0 {
                    tracing::warn!(id = %item.id, "The answer for a delivery waits: {error:#}");
                }
                sleep(pause(times)).await;
                times += 1;
            }
        }
    }
}

/// The chat and the thread of a place.
fn place(place: &str) -> Option<(i64, Option<i64>)> {
    let Some((chat, thread)) = place.split_once(':') else {
        return Some((place.parse().ok()?, None));
    };
    let thread: i64 = thread.parse().ok()?;
    Some((chat.parse().ok()?, (thread > 0).then_some(thread)))
}

fn refused(reason: impl Into<String>) -> Outcome {
    Outcome::Failed {
        failure: Failed::Refused,
        reason: reason.into(),
        retry_after_ms: None,
    }
}

async fn show(client: &TelegramClient, item: &Item) -> Outcome {
    let Some((chat, thread)) = place(&item.place) else {
        return refused("Not a place of Telegram");
    };
    let at = json!({"chat_id": chat, "message_thread_id": thread});
    let done = match &item.said {
        Said::Message(message) => send(client, at, message).await,
        Said::File(file) => {
            let path = Path::new(item.path.as_deref().unwrap_or_default());
            upload(client, (chat, thread), file, path).await
        }
        Said::PlaceNew { title } => post(
            client,
            "createForumTopic",
            &json!({"chat_id": chat, "name": title}),
        )
        .await
        .and_then(|topic| named(&topic["message_thread_id"])),
        Said::PlaceChange { title, icon } => change(client, at, title.as_deref(), icon).await,
        Said::Live { receipt, words } => {
            let body = json!({"chat_id": chat, "message_id": number(receipt)});
            let changed = match words {
                Some(words) => worded(client, "editMessageText", body, words).await,
                None => post(client, "deleteMessage", &body).await,
            };
            changed.map(|_| receipt.clone())
        }
        Said::Stage { original, stage } => {
            let reaction: Vec<Value> = emoji(*stage)
                .map(|emoji| json!({"type": "emoji", "emoji": emoji}))
                .into_iter()
                .collect();
            let body =
                json!({"chat_id": chat, "message_id": number(original), "reaction": reaction});
            post(client, "setMessageReaction", &body)
                .await
                .map(|_| String::new())
        }
        Said::Working => {
            let mut body = at;
            body["action"] = json!("typing");
            post(client, "sendChatAction", &body)
                .await
                .map(|_| String::new())
        }
    };
    match done {
        Ok(receipt) => Outcome::Published { receipt },
        Err(error) => {
            let outcome = failed(&error);
            if let Outcome::Failed {
                retry_after_ms: Some(wait),
                ..
            } = &outcome
            {
                client.projection_backoff(chat, wait.div_ceil(1000)).await;
            }
            // What was asked is so already: that is how it had to end.
            match (&item.said, &outcome) {
                (Said::Live { receipt, .. }, Outcome::Failed { reason, .. })
                    if reason.contains("message is not modified") =>
                {
                    Outcome::Published {
                        receipt: receipt.clone(),
                    }
                }
                (Said::PlaceChange { .. }, Outcome::Failed { reason, .. })
                    if reason.contains("TOPIC_NOT_MODIFIED") =>
                {
                    Outcome::Published {
                        receipt: String::new(),
                    }
                }
                _ => outcome,
            }
        }
    }
}

/// What an error of Telegram proves.
pub(super) fn failed(error: &anyhow::Error) -> Outcome {
    let later = |reason: String, wait: Option<u64>| Outcome::Failed {
        failure: Failed::Later,
        reason,
        retry_after_ms: wait.map(|seconds| seconds.max(1) * 1000),
    };
    if error.is::<NotSubmitted>() {
        return later("No connection to Telegram".into(), None);
    }
    let Some(said) = error.downcast_ref::<TelegramError>() else {
        return Outcome::Uncertain {
            reason: "Telegram did not say if it took it".into(),
        };
    };
    let reason: String = said.description.chars().take(500).collect();
    match said.status.as_u16() {
        429 => later(reason, Some(said.retry_after.unwrap_or(1))),
        400..500 => {
            let low = reason.to_lowercase();
            let gone = ["message to edit not found", "message to delete not found"];
            let failure = if gone.iter().any(|gone| low.contains(gone)) {
                Failed::Gone
            } else {
                Failed::Refused
            };
            Outcome::Failed {
                failure,
                reason,
                retry_after_ms: None,
            }
        }
        _ => Outcome::Uncertain { reason },
    }
}

async fn post(client: &TelegramClient, method: &str, body: &Value) -> Result<Value> {
    client.direct_json(method, Some(body), false, None).await
}

fn number(name: &str) -> i64 {
    name.parse().unwrap_or(0)
}

/// Telegram's number for something, as a receipt.
fn named(number: &Value) -> Result<String> {
    let number = number.as_i64().context("Telegram did not say its number")?;
    Ok(number.to_string())
}

pub(super) async fn send(client: &TelegramClient, at: Value, message: &Message) -> Result<String> {
    let mut body = at;
    if message.quiet {
        body["disable_notification"] = json!(true);
    }
    if let Some(answers) = &message.answers {
        body["reply_parameters"] = answering(number(answers));
    }
    if !message.choices.is_empty() {
        let rows: Vec<Vec<Value>> = (message.choices.iter())
            .map(|row| {
                (row.iter())
                    .map(|c| json!({"text": c.label, "callback_data": c.value}))
                    .collect()
            })
            .collect();
        body["reply_markup"] = json!({"inline_keyboard": rows});
    }
    let sent = worded(client, "sendMessage", body, &message.words).await?;
    named(&sent["message_id"])
}

/// Writes a text as Telegram's HTML. A refused format proves that nothing was
/// shown: the words go bare.
async fn worded(
    client: &TelegramClient,
    method: &str,
    mut body: Value,
    words: &Words,
) -> Result<Value> {
    if !words.made_of.is_empty() {
        body["text"] = json!(html(words));
        body["parse_mode"] = json!("HTML");
        match post(client, method, &body).await {
            Err(error) if misread(&error) => {
                tracing::warn!("A text goes with no format: {error:#}");
            }
            done => return done,
        }
        if let Some(body) = body.as_object_mut() {
            body.remove("parse_mode");
        }
    }
    body["text"] = json!(words.text);
    post(client, method, &body).await
}

/// Each of its texts by its own marks.
fn html(words: &Words) -> String {
    use daimon_telegram_text::{render_part, render_said};
    let (mut html, mut from) = (String::new(), 0);
    let mut add = |piece: &str, reads: &Reads| {
        if piece.is_empty() {
            return;
        }
        html.push_str(&match reads {
            Reads::AsItIs => render_said("", piece),
            Reads::Heading => render_said(piece, ""),
            Reads::Markdown(part) => {
                let part = daimon_telegram_text::Part {
                    block: part.block.as_deref(),
                    closes: part.closes,
                    begun: part.begun,
                    goes_on: part.goes_on,
                };
                render_part(piece, &part)
            }
        });
    };
    for stretch in &words.made_of {
        add(
            words.text.get(from..stretch.end).unwrap_or_default(),
            &stretch.reads,
        );
        from = stretch.end;
    }
    add(words.text.get(from..).unwrap_or_default(), &Reads::AsItIs);
    html
}

/// Whether Telegram refused how a text was written, and not the text.
fn misread(error: &anyhow::Error) -> bool {
    let Some(said) = error.downcast_ref::<TelegramError>() else {
        return false;
    };
    let why = said.description.to_lowercase();
    let of_the_format = [
        "parse entities",
        "too long",
        "text is empty",
        "text must be non-empty",
    ];
    said.status == reqwest::StatusCode::BAD_REQUEST && of_the_format.iter().any(|w| why.contains(w))
}

/// How a file is shown in the chat: a picture, a video and a sound open and
/// play there; any other one is a document.
fn shown_as(file: &File) -> UploadKind {
    match file.media_type.as_str() {
        "image/png" | "image/jpeg" | "image/webp" if file.bytes <= MAX_PHOTO => UploadKind::Photo,
        kind if kind.starts_with("video/") => UploadKind::Video,
        kind if kind.starts_with("audio/") => UploadKind::Audio,
        _ => UploadKind::Document,
    }
}

/// Telegram refuses some pictures, videos and sounds (their shape, or what it
/// cannot decode), which proves that nothing was shown: they go as documents.
async fn upload(
    client: &TelegramClient,
    at: (i64, Option<i64>),
    file: &File,
    path: &Path,
) -> Result<String> {
    let answers = file.answers.as_deref().map(number);
    let kind = shown_as(file);
    let sent = match client.upload_file(at, kind, path, file, answers).await {
        Err(error)
            if !matches!(kind, UploadKind::Document)
                && error
                    .downcast_ref::<TelegramError>()
                    .is_some_and(|said| said.status == reqwest::StatusCode::BAD_REQUEST) =>
        {
            let document = UploadKind::Document;
            client.upload_file(at, document, path, file, answers).await
        }
        sent => sent,
    };
    Ok(sent?.message_id.to_string())
}

/// Gives the place another title or icon.
async fn change(
    client: &TelegramClient,
    at: Value,
    title: Option<&str>,
    icon: &Option<String>,
) -> Result<String> {
    let mut body = at;
    if let Some(title) = title {
        body["name"] = json!(title);
    }
    if let Some(icon) = icon {
        body["icon_custom_emoji_id"] = json!(icon);
    }
    post(client, "editForumTopic", &body).await?;
    Ok(String::new())
}

/// The reaction for a stage: the old engine's vocabulary
/// (`src/app/acceptance_reactions.rs`). `None` takes the reaction away.
fn emoji(stage: Stage) -> Option<&'static str> {
    match stage {
        Stage::Received => Some("👀"),
        Stage::Incorporated => Some("✍"),
        Stage::Answered => Some("👌"),
        Stage::Failed => Some("😱"),
        Stage::Held => Some("😴"),
        Stage::Withdrawn => None,
    }
}
