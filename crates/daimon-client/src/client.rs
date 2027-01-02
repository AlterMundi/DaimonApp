//! The HTTP binding of the API with a device grant.

use std::fmt::{self, Write as _};
use std::time::Duration;

use reqwest::{Method, StatusCode, header};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::press::{Going, Press, waited};
use crate::v1;

/// How long one request may take.
const DEADLINE: Duration = Duration::from_secs(20);
/// How long a connection takes at most. What a person says is said now: without a way to the
/// Gateway it is not sent, also when its own time is long, as that of a file.
const CONNECT_DEADLINE: Duration = Duration::from_secs(4);
/// The same for the list of conversations: the Gateway asks each one how it is.
const LIST_DEADLINE: Duration = Duration::from_secs(60);
/// The same for a part read aloud: the voice is made while it waits.
const SPEECH_DEADLINE: Duration = Duration::from_secs(120);
/// How long one hearing of the changes lasts at most.
const CHANGES_LIFE: Duration = Duration::from_secs(3600);
/// How long the notices may be silent.
const SILENCE: Duration = Duration::from_secs(45);
/// The most bytes of one notice.
const NOTICE: usize = 65536;
/// The same for the bytes of a file, on a slow link.
const FILE_DEADLINE: Duration = Duration::from_secs(600);

/// The credential of a device: the file that enrolling one writes
/// (`telecodex.companion-device/v1`), or what an app gets from its person.
/// Writing it out gives the secret: only where the app keeps it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Device {
    /// Where the Gateway is served, scheme and host.
    pub origin: String,
    /// The path it is served under.
    pub prefix: String,
    /// What the Gateway said of its end when it was given, in seconds since 1970; 0: it
    /// has none. It decides nothing: an access ended when the Gateway says so.
    pub expires: i64,
    authorization: String,
    csrf: String,
}

impl Device {
    /// The credential of an app that made its own secret.
    pub(crate) fn of_app(
        origin: String,
        prefix: String,
        expires: i64,
        secret: &str,
        csrf: String,
    ) -> Self {
        Self {
            origin,
            prefix,
            expires,
            authorization: format!("Companion {secret}"),
            csrf,
        }
    }
}

impl fmt::Debug for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Device")
            .field("origin", &self.origin)
            .field("prefix", &self.prefix)
            .field("expires", &self.expires)
            .finish_non_exhaustive()
    }
}

/// Why a call has no answer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The access is gone: this client's view is over. On a submission it does
    /// not say whether the original was retained.
    #[error("access ended: {0}")]
    AccessEnded(String),
    /// This one is not granted; the rest of the access stands. On a submission
    /// it does not say whether the original was retained either: the grant is
    /// checked again after the write.
    #[error("not granted: {0}")]
    Denied(String),
    /// This attempt was refused and wrote nothing. An earlier one with the same
    /// identity may have been retained, so this does not free the identity: the
    /// original keeps it, and other words take another.
    #[error("attempt refused: {0}")]
    AttemptRefused(String),
    /// Nobody can say whether the original was retained. Read its receipt with
    /// the same identity; never send it again with another.
    #[error("unconfirmed: {0}")]
    Unconfirmed(String),
    /// A submission found no way to the Gateway: nothing of this attempt left. It says
    /// nothing of an earlier one with the same identity.
    #[error("not sent: {0}")]
    Unsent(String),
    /// The request is not valid as it is. On a submission it says nothing of an
    /// earlier one with the same identity.
    #[error("refused: {0}")]
    Refused(String),
    /// The home was asked for an original and says that it does not know of it. Only its
    /// receipt gives this, and it is of that moment: one that leaves later may arrive.
    #[error("not known: {0}")]
    NotKnown(String),
    /// Nothing is known now; the same read may be asked again.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// The voice that reads cannot now, and there is another one. It never reads
    /// by itself: only when the person asks for it.
    #[error("the voice is not available: {detail}")]
    NoVoice {
        /// What happened.
        detail: String,
        /// The other one, to give to [`Client::listen`].
        backup: String,
    },
}

/// One paired conversation, read and written with a device grant.
///
/// A call is one request: nothing is tried again and nothing goes on after it.
/// Dropping the call ends it, so a view that ends leaves nothing behind.
#[derive(Clone, Debug)]
pub struct Client {
    http: reqwest::Client,
    base: String,
    device: Device,
}

impl Client {
    /// A client of the Gateway that enrolled this device.
    pub fn new(device: Device) -> Result<Self, Error> {
        let base = format!("{}{}", device.origin, device.prefix.trim_end_matches('/'));
        Self::at(&base, device)
    }

    /// The same, reached at another address: a tunnel or a test. The credential
    /// is sent to it, so it is never one that an answer or a message names.
    pub fn at(base: &str, device: Device) -> Result<Self, Error> {
        Ok(Self {
            http: agent()?,
            base: format!("{base}/api/gateway/v1"),
            device,
        })
    }

    /// What this grant may use.
    pub async fn descriptor(&self) -> Result<v1::Descriptor, Error> {
        self.read("", &[]).await
    }

    /// Whether what is at this address serves this client. It does not when there is
    /// nothing there (404), when it says that this client is not one that it serves
    /// (426), and when it answers something else than what it is. An error is that
    /// nobody knows: any other answer, or none.
    pub async fn is_served(&self) -> Result<bool, Error> {
        let lost = |e: reqwest::Error| Error::Unavailable(e.without_url().to_string());
        let response = self.request(Method::GET, "").send().await.map_err(lost)?;
        let status = response.status();
        if status.is_success() {
            let body = response.bytes().await.map_err(lost)?;
            return Ok(serde_json::from_slice::<v1::Descriptor>(&body)
                .is_ok_and(|said| said.schema == v1::API && said.api == 1));
        }
        match status {
            StatusCode::NOT_FOUND | StatusCode::UPGRADE_REQUIRED => Ok(false),
            _ => Err(failure(status, v1::Failure::default())),
        }
    }

    /// `stream.events`: what came after a sequence, oldest first.
    pub async fn stream_after(&self, after: i64) -> Result<v1::StreamPage, Error> {
        self.read("/stream", &[("after", after.to_string())]).await
    }

    /// `stream.events`: the latest events before a sequence (0: the newest),
    /// oldest first; only those of one topic when it is given.
    pub async fn stream_before(
        &self,
        before: i64,
        topic: Option<&v1::Topic>,
    ) -> Result<v1::StreamPage, Error> {
        let mut query = vec![("before", before.to_string())];
        if let Some(topic) = topic {
            query.push(("topic", topic.0.clone()));
        }
        self.read("/stream", &query).await
    }

    /// `stream.events`: only where these instructions stand now, at most
    /// [`v1::INSTRUCTION_READ`].
    pub async fn instructions(&self, named: &[String]) -> Result<v1::StreamInstructions, Error> {
        self.read("/stream", &[("instructions", named.join(","))])
            .await
    }

    /// `event.text`: the whole text of one event, which its page may cut. It is
    /// [`Error::Refused`] when there is no such event or its whole text is not
    /// kept.
    pub async fn event_text(&self, seq: i64) -> Result<String, Error> {
        let whole: v1::EventText = self.read(&format!("/stream/{seq}/text"), &[]).await?;
        if whole.seq == seq {
            Ok(whole.text)
        } else {
            Err(Error::Unavailable("the answer is of another event".into()))
        }
    }

    /// `file.read`: the bytes of one file of an event, checked against what the
    /// event says of it. It is [`Error::Refused`] when it is no longer kept.
    pub async fn file(&self, seq: i64, file: &v1::StreamFile) -> Result<Vec<u8>, Error> {
        let unread = |e: reqwest::Error| Error::Unavailable(e.without_url().to_string());
        let other = || Error::Unavailable("the file is not the one the event names".into());
        if file.sha256.len() != 64 || !file.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Refused("the event names no digest of it".into()));
        }
        let mut response = self
            .request(Method::GET, &format!("/stream/{seq}/files/{}", file.sha256))
            .timeout(FILE_DEADLINE)
            .send()
            .await
            .map_err(unread)?;
        let status = response.status();
        if !status.is_success() {
            let body = response.bytes().await.unwrap_or_default();
            return Err(failure(
                status,
                serde_json::from_slice(&body).unwrap_or_default(),
            ));
        }
        let mut bytes = Vec::new();
        while let Some(more) = response.chunk().await.map_err(unread)? {
            bytes.extend_from_slice(&more);
            // No more of it is kept than the event says there is.
            if bytes.len() as u64 > file.bytes {
                return Err(other());
            }
        }
        if bytes.len() as u64 == file.bytes
            && format!("{:x}", Sha256::digest(&bytes)) == file.sha256
        {
            Ok(bytes)
        } else {
            Err(other())
        }
    }

    /// The person's conversations and how each one is now, the last used first.
    pub async fn conversations(&self) -> Result<v1::Conversations, Error> {
        let request = self
            .to(Method::GET, format!("{}/topics", self.base))
            .timeout(LIST_DEADLINE);
        answered(request).await.map_err(unread)
    }

    /// The same, of those that the person put away.
    pub async fn archived(&self) -> Result<v1::Conversations, Error> {
        let request = self
            .to(Method::GET, format!("{}/topics", self.base))
            .query(&[("archived", "true")])
            .timeout(LIST_DEADLINE);
        answered(request).await.map_err(unread)
    }

    /// `topic.archive`: puts a conversation away, or brings it back. Asked again,
    /// it is the same.
    pub async fn archive(&self, topic: &v1::Topic, archived: bool) -> Result<(), Error> {
        let said = v1::Archived { archived };
        let request = self
            .act(&format!("/topics/{}/archive", topic.0))
            .json(&said);
        let now: v1::Archived = answered(request).await.map_err(unread)?;
        if now == said {
            Ok(())
        } else {
            Err(Error::Unavailable("it is not as it was asked".into()))
        }
    }

    /// `alert.list`: what is wrong now that concerns the person, in the words of `language`.
    pub async fn alerts(&self, language: &str) -> Result<v1::Alerts, Error> {
        self.read("/alerts", &[("language", language.to_owned())])
            .await
    }

    /// Tells when there is something new to read, until it is dropped or ends.
    pub async fn changes(&self) -> Result<Changes, Error> {
        let lost = |e: reqwest::Error| Error::Unavailable(e.without_url().to_string());
        let request = self
            .to(Method::GET, format!("{}/changes", self.base))
            .timeout(CHANGES_LIFE);
        let mut response = request.send().await.map_err(lost)?;
        let status = response.status();
        if !status.is_success() {
            let mut body = Vec::new();
            while let Ok(Some(more)) = response.chunk().await {
                body.extend_from_slice(&more);
            }
            return Err(failure(
                status,
                serde_json::from_slice(&body).unwrap_or_default(),
            ));
        }
        Ok(Changes {
            response,
            held: Vec::new(),
            heard: Instant::now(),
        })
    }

    /// `original.list`: the newest originals and the conversation as it is now.
    pub async fn originals(&self) -> Result<v1::OriginalPage, Error> {
        self.read("/originals", &[]).await
    }

    /// Whose app this is: a name without a meaning, the same each time that this person
    /// connects an app to this home, and another for another person. What an app keeps of
    /// one is not for the other. None: the Gateway does not say it, and nothing proves
    /// that it is who it was before.
    pub async fn person(&self) -> Result<Option<String>, Error> {
        Ok(self.descriptor().await?.client.person)
    }

    /// `original.submit`. The caller keeps the original until this answers, or
    /// until its receipt does.
    pub async fn submit(
        &self,
        original: &v1::OriginalSubmit,
        press: Press,
    ) -> Result<v1::OriginalSubmitted, Error> {
        if let Some(name) = original.said_twice() {
            return Err(Error::Refused(format!("{name} is said twice")));
        }
        let said = press.ago_ms();
        let original = v1::OriginalSubmit {
            given_ago_ms: Some(said),
            ..original.clone()
        };
        let body = serde_json::to_vec(&original).map_err(|e| Error::Refused(e.to_string()))?;
        let request = self
            .act("/originals")
            .header(header::CONTENT_TYPE, "application/json")
            .body(reqwest::Body::wrap(Going::new(press, said, body)));
        submitted(request, &original.id).await
    }

    /// `file.upload`: keeps the bytes of a file that an original will name. The
    /// same file may be kept again: its name is its digest.
    pub async fn upload(&self, file: &v1::OriginalFile, bytes: Vec<u8>) -> Result<(), Error> {
        if bytes.len() as u64 != file.size || format!("{:x}", Sha256::digest(&bytes)) != file.sha256
        {
            return Err(Error::Refused("these are not the bytes of the file".into()));
        }
        let named = serde_json::to_string(file).map_err(|e| Error::Refused(e.to_string()))?;
        let request = self
            .act("/files")
            .timeout(FILE_DEADLINE)
            .header("x-file-reference", escaped(&named))
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes);
        let _: Value = answered(request).await.map_err(unread)?;
        Ok(())
    }

    /// `voice.submit`: a recording as an original. Its words come in the stream,
    /// under the same identity.
    pub async fn speak(
        &self,
        voice: &v1::VoiceOriginal,
        audio: Vec<u8>,
        press: Press,
    ) -> Result<v1::OriginalSubmitted, Error> {
        let said = press.ago_ms();
        let mut request = self
            .act("/voice")
            .timeout(FILE_DEADLINE)
            .header("x-input-binding", &voice.binding.0)
            .header("x-input-id", &voice.id.0)
            .header("x-audio-sha256", format!("{:x}", Sha256::digest(&audio)))
            .header("x-given-ago-ms", said)
            .header(header::CONTENT_TYPE, &voice.media_type);
        if let Some(reply) = &voice.reply {
            request = request
                .header("x-reply-source", &reply.source)
                .header("x-reply-revision", &reply.revision);
        }
        let body = reqwest::Body::wrap(Going::new(press, said, audio));
        submitted(request.body(body), &voice.id).await
    }

    /// `speech.read`: a part of a text of the stream read aloud, from an offset
    /// that starts at 0 and that each part gives for the next one. `whole` is the
    /// text as it is seen, which says that it is still the same. `voice` is the one
    /// that [`Error::NoVoice`] named and the person asked for; without it, reads the
    /// one that they have chosen.
    pub async fn listen(
        &self,
        seq: i64,
        whole: &str,
        offset: u64,
        voice: Option<&str>,
    ) -> Result<Spoken, Error> {
        let lost = |e: reqwest::Error| Error::Unavailable(e.without_url().to_string());
        let mut body = json!({
            "source": format!("stream:{seq}"),
            "revision": format!("{:x}", Sha256::digest(whole)),
            "offset": offset,
        });
        if let Some(voice) = voice {
            body["speech_provider"] = json!(voice);
        }
        let request = self.act("/speech").timeout(SPEECH_DEADLINE).json(&body);
        let response = request.send().await.map_err(lost)?;
        let status = response.status();
        if !status.is_success() {
            let body = response.bytes().await.unwrap_or_default();
            let mut body: v1::Failure = serde_json::from_slice(&body).unwrap_or_default();
            let other = body.backup_provider.take();
            let other = other.filter(|_| body.backup_available == Some(true));
            return Err(match (failure(status, body), other) {
                (Error::Unavailable(detail), Some(backup)) => Error::NoVoice { detail, backup },
                (error, _) => error,
            });
        }
        let next = response.headers().get("x-presentation-next-offset");
        let next = next.and_then(|n| n.to_str().ok()?.parse().ok());
        let voice = response.headers().get("x-speech-provider");
        let voice = voice.and_then(|v| Some(v.to_str().ok()?.to_owned()));
        let audio = response.bytes().await.map_err(lost)?.to_vec();
        Ok(Spoken { audio, next, voice })
    }

    /// `voice.list`: the voices that can read, and which one does.
    pub async fn voices(&self) -> Result<v1::Voices, Error> {
        self.read("/speech/voices", &[]).await
    }

    /// `voice.choose`: this one reads from now on, on each device of the person.
    pub async fn choose_voice(&self, name: &str) -> Result<v1::Voices, Error> {
        let request = self.act("/speech/voice").json(&json!({ "voice": name }));
        answered(request).await.map_err(unread)
    }

    /// `voice.sample`: how one of them sounds. A WAV.
    pub async fn voice_sample(&self, name: &str) -> Result<Vec<u8>, Error> {
        let lost = |e: reqwest::Error| Error::Unavailable(e.without_url().to_string());
        let request = self.act("/speech/voices/sample").timeout(SPEECH_DEADLINE);
        let response = request
            .json(&json!({ "voice": name }))
            .send()
            .await
            .map_err(lost)?;
        let status = response.status();
        let body = response.bytes().await.map_err(lost)?;
        if !status.is_success() {
            return Err(failure(
                status,
                serde_json::from_slice(&body).unwrap_or_default(),
            ));
        }
        Ok(body.to_vec())
    }

    /// `live.write`: says what is so now. Nobody waits for it: one that does not
    /// arrive is not said again, and the next one says all.
    pub async fn live(&self, what: &crate::live::Write) -> Result<(), Error> {
        let _: Value = answered(self.act("/live").json(what))
            .await
            .map_err(unread)?;
        Ok(())
    }

    /// `original.receipt`: where one original stands. It is [`Error::NotKnown`] only when
    /// the home says so in its code: no other refusal is proof that it never arrived.
    pub async fn receipt(&self, id: &v1::OriginalId) -> Result<v1::OriginalReceipt, Error> {
        let request = self.request(Method::GET, &format!("/originals/{}", id.0));
        let receipt: v1::OriginalReceipt = answered(request).await.map_err(|answer| {
            let not_known = matches!(&answer, Answer::Failed(StatusCode::CONFLICT, body)
                if body.code.as_deref() == Some(v1::NOT_KNOWN));
            match unread(answer) {
                Error::Refused(detail) if not_known => Error::NotKnown(detail),
                error => error,
            }
        })?;
        of(id, &receipt.id)?;
        Ok(receipt)
    }

    /// `original.updates`: what was said in the turn of one original.
    pub async fn updates(&self, id: &v1::OriginalId) -> Result<v1::OriginalUpdates, Error> {
        let updates: v1::OriginalUpdates = self
            .read(&format!("/originals/{}/updates", id.0), &[])
            .await?;
        of(id, &updates.original)?;
        Ok(updates)
    }

    async fn read<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, Error> {
        let request = self.request(Method::GET, path).query(query);
        answered(request).await.map_err(unread)
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.to(method, format!("{}{path}", self.base))
    }

    fn to(&self, method: Method, url: String) -> reqwest::RequestBuilder {
        self.http
            .request(method, url)
            .header(header::AUTHORIZATION, &self.device.authorization)
    }

    /// A request that does something: with what says that it is not a page's.
    fn act(&self, path: &str) -> reqwest::RequestBuilder {
        self.request(Method::POST, path)
            .header("x-dashboard-csrf", &self.device.csrf)
            .header(header::ORIGIN, &self.device.origin)
    }
}

/// A part of a text read aloud.
#[derive(Clone, PartialEq, Eq)]
pub struct Spoken {
    /// A WAV.
    pub audio: Vec<u8>,
    /// Where the next part starts. None: this was the last.
    pub next: Option<u64>,
    /// Who read it, as the Gateway names them.
    pub voice: Option<String>,
}

impl fmt::Debug for Spoken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Spoken")
            .field("bytes", &self.audio.len())
            .field("next", &self.next)
            .field("voice", &self.voice)
            .finish()
    }
}

/// What makes the requests.
pub(crate) fn agent() -> Result<reqwest::Client, Error> {
    let understands = [(
        header::HeaderName::from_static(v1::UNDERSTANDS_HEADER),
        header::HeaderValue::from(v1::UNDERSTANDS),
    )];
    reqwest::Client::builder()
        .default_headers(understands.into_iter().collect())
        .timeout(DEADLINE)
        .connect_timeout(CONNECT_DEADLINE)
        // The credential goes only where it was given.
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| Error::Unavailable(e.to_string()))
}

/// A header that has any words: as the page's `encodeURIComponent`.
fn escaped(said: &str) -> String {
    let mut out = String::with_capacity(said.len() * 2);
    for byte in said.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}"); // a String takes all
        }
    }
    out
}

/// Sends an original, whatever it is made of.
async fn submitted(
    request: reqwest::RequestBuilder,
    id: &v1::OriginalId,
) -> Result<v1::OriginalSubmitted, Error> {
    let submitted: v1::OriginalSubmitted = match answered(request).await {
        Ok(submitted) => submitted,
        Err(Answer::Failed(status, body)) => return Err(not_submitted(status, body)),
        Err(Answer::Unsent(detail)) => return Err(Error::Unsent(detail)),
        Err(Answer::Unread(detail)) => return Err(Error::Unconfirmed(detail)),
    };
    if submitted.id() == id {
        Ok(submitted)
    } else {
        Err(Error::Unconfirmed(OTHER.into()))
    }
}

pub(crate) async fn answered<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
) -> Result<T, Answer> {
    let unread = |e: reqwest::Error| Answer::Unread(e.without_url().to_string());
    let unsent = |e: reqwest::Error| {
        if e.is_connect() || waited(&e) {
            // there was no connection to write in, or it came too late
            Answer::Unsent(e.without_url().to_string())
        } else {
            unread(e)
        }
    };
    let response = request.send().await.map_err(unsent)?;
    let status = response.status();
    if status.is_success() {
        let body = response.bytes().await.map_err(unread)?;
        return serde_json::from_slice(&body)
            .map_err(|e| Answer::Unread(format!("the answer could not be read: {e}")));
    }
    // The status is known by now, also when its body cannot be read.
    let body = response.bytes().await.unwrap_or_default();
    let body = serde_json::from_slice(&body).unwrap_or_default();
    Err(Answer::Failed(status, body))
}

/// What [`Client::changes`] gives.
#[derive(Debug)]
pub struct Changes {
    response: reqwest::Response,
    held: Vec<u8>,
    heard: Instant,
}

impl Changes {
    /// The next notice: what changed (`stream`, `conversation`, `alerts`), or nothing
    /// when the Gateway only says that it is there. It is none when the notices end,
    /// and then they are asked for again. A call that is dropped loses nothing.
    pub async fn next(&mut self) -> Result<Option<Vec<String>>, Error> {
        loop {
            if let Some(end) = self.held.windows(2).position(|two| two == b"\n\n") {
                let block: Vec<u8> = self.held.drain(..end + 2).collect();
                let block = String::from_utf8_lossy(&block);
                if block.lines().any(|line| line == "event: expired") {
                    return Err(Error::AccessEnded("the access ended".into()));
                }
                let said = block.lines().find_map(|line| line.strip_prefix("data: "));
                let said: Value = said
                    .and_then(|said| serde_json::from_str(said).ok())
                    .unwrap_or_default();
                let named = said["changes"].as_array().into_iter().flatten();
                let named = named.filter_map(|name| Some(name.as_str()?.to_owned()));
                return Ok(Some(named.collect()));
            }
            // A silence is a lost link: a notice comes every fifteen seconds.
            let more = tokio::time::timeout_at(self.heard + SILENCE, self.response.chunk())
                .await
                .map_err(|_| Error::Unavailable("nothing is heard".into()))?
                .map_err(|e| Error::Unavailable(e.without_url().to_string()))?;
            let Some(more) = more else { return Ok(None) };
            self.heard = Instant::now();
            self.held.extend_from_slice(&more);
            if self.held.len() > NOTICE {
                return Err(Error::Unavailable("a notice is too long".into()));
            }
        }
    }
}

/// A read that gave no document.
pub(crate) fn unread(answer: Answer) -> Error {
    match answer {
        Answer::Failed(status, body) => failure(status, body),
        Answer::Unsent(detail) | Answer::Unread(detail) => Error::Unavailable(detail),
    }
}

/// An answer about another original than the one asked for.
const OTHER: &str = "the answer is of another original";

fn of(asked: &v1::OriginalId, answered: &v1::OriginalId) -> Result<(), Error> {
    if asked == answered {
        Ok(())
    } else {
        Err(Error::Unavailable(OTHER.into()))
    }
}

/// An answer that is not the document asked for.
pub(crate) enum Answer {
    /// The Gateway said no.
    Failed(StatusCode, v1::Failure),
    /// The Gateway was not reached: it was not asked.
    Unsent(String),
    /// There is none, or it could not be read.
    Unread(String),
}

/// What a status means to a client, and what its body says.
pub(crate) fn failure(status: StatusCode, body: v1::Failure) -> Error {
    let detail = match body.detail {
        Value::Null => status.to_string(),
        Value::String(words) => words,
        fields => fields.to_string(),
    };
    match status {
        StatusCode::UNAUTHORIZED => Error::AccessEnded(detail),
        StatusCode::FORBIDDEN => Error::Denied(detail),
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => Error::Unavailable(detail),
        status if status.is_client_error() => Error::Refused(detail),
        _ => Error::Unavailable(detail),
    }
}

/// The same for a submission: what does not say that nothing was written is
/// unconfirmed.
fn not_submitted(status: StatusCode, body: v1::Failure) -> Error {
    let wrote_nothing = body.submission_attempted == Some(false);
    let doubt = body.code.is_some() && !wrote_nothing;
    let reason = body.reason.clone();
    match failure(status, body) {
        ended @ (Error::AccessEnded(_) | Error::Denied(_)) => ended,
        Error::Refused(detail) if wrote_nothing => Error::AttemptRefused(reason.unwrap_or(detail)),
        refused @ Error::Refused(_) if status == StatusCode::BAD_REQUEST && !doubt => refused,
        Error::Refused(detail) | Error::Unavailable(detail) => Error::Unconfirmed(detail),
        other => other,
    }
}
