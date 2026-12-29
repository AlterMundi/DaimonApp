//! The HTTP binding of the API with a device grant.

use std::fmt;
use std::time::Duration;

use reqwest::{Method, StatusCode, header};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use crate::v1;

/// How long one request may take.
const DEADLINE: Duration = Duration::from_secs(20);

/// The credential file that enrolling a device writes
/// (`telecodex.companion-device/v1`).
#[derive(Clone, Deserialize)]
pub struct Device {
    /// Where the Gateway is served, scheme and host.
    pub origin: String,
    /// The path it is served under.
    pub prefix: String,
    /// When the grant ends, in seconds since 1970.
    pub expires: i64,
    authorization: String,
    csrf: String,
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
    /// The original was not retained, and it may be changed and sent.
    #[error("not sent: {0}")]
    NotSent(String),
    /// Nobody can say whether the original was retained. Read its receipt with
    /// the same identity; never send it again with another.
    #[error("unconfirmed: {0}")]
    Unconfirmed(String),
    /// The request is not valid as it is.
    #[error("refused: {0}")]
    Refused(String),
    /// Nothing is known now; the same read may be asked again.
    #[error("unavailable: {0}")]
    Unavailable(String),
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

    /// The same, reached at another address, as a tunnel or a test.
    pub fn at(base: &str, device: Device) -> Result<Self, Error> {
        let http = reqwest::Client::builder()
            .timeout(DEADLINE)
            // The credential goes only where it was enrolled.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| Error::Unavailable(e.to_string()))?;
        Ok(Self {
            http,
            base: format!("{base}/api/gateway/v1"),
            device,
        })
    }

    /// What this grant may use.
    pub async fn descriptor(&self) -> Result<v1::Descriptor, Error> {
        self.read("", &[]).await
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

    /// `original.list`: the newest originals and the conversation as it is now.
    pub async fn originals(&self) -> Result<v1::OriginalPage, Error> {
        self.read("/originals", &[]).await
    }

    /// `original.submit`. The caller keeps the original until this answers, or
    /// until its receipt does.
    pub async fn submit(
        &self,
        original: &v1::OriginalSubmit,
    ) -> Result<v1::OriginalReceipt, Error> {
        let request = self
            .request(Method::POST, "/originals")
            .header("x-dashboard-csrf", &self.device.csrf)
            .header(header::ORIGIN, &self.device.origin)
            .json(original);
        self.answer(request).await.map_err(|error| match error {
            Error::Unavailable(detail) => Error::Unconfirmed(detail),
            other => other,
        })
    }

    /// `original.receipt`: where one original stands.
    pub async fn receipt(&self, id: &v1::OriginalId) -> Result<v1::OriginalReceipt, Error> {
        self.read(&format!("/originals/{}", id.0), &[]).await
    }

    /// `original.updates`: what was said in the turn of one original.
    pub async fn updates(&self, id: &v1::OriginalId) -> Result<v1::OriginalUpdates, Error> {
        self.read(&format!("/originals/{}/updates", id.0), &[])
            .await
    }

    async fn read<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<T, Error> {
        self.answer(self.request(Method::GET, path).query(query))
            .await
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.base))
            .header(header::AUTHORIZATION, &self.device.authorization)
    }

    async fn answer<T: DeserializeOwned>(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<T, Error> {
        let unavailable = |e: reqwest::Error| Error::Unavailable(e.without_url().to_string());
        let response = request.send().await.map_err(unavailable)?;
        let status = response.status();
        let body = response.bytes().await.map_err(unavailable)?;
        if status.is_success() {
            return serde_json::from_slice(&body)
                .map_err(|e| Error::Unavailable(format!("the answer could not be read: {e}")));
        }
        Err(failure(
            status,
            serde_json::from_slice(&body).unwrap_or_default(),
        ))
    }
}

/// What a status and its body mean to a client.
fn failure(status: StatusCode, body: v1::Failure) -> Error {
    if body.code.as_deref() == Some("not_submitted") {
        return Error::NotSent(body.reason.unwrap_or_default());
    }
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
