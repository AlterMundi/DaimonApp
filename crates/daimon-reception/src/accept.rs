//! The person accepts an app as a device of theirs, in their own browser, and
//! sees and takes back the ones that they have.
//!
//! An app asks and is given nothing. Who decides is the person with the session
//! of their Home, which is asked each time; no device accepts, lists or takes
//! back another one. What is waited for lives here only, and for ten minutes.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::Unknown;
use crate::grants::{DEVICES, Grants, now, sha256};
use crate::permits::Authority;

/// How many may wait at once, and for how long.
const WAITING: usize = 16;
const WAIT: Duration = Duration::from_secs(600);
/// How long the Home has to say who it is.
const ASKS: Duration = Duration::from_secs(6);
/// The most that it says.
const SAYS: usize = 8192;

/// How this door is reached in the Home of the person.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accepts {
    /// Its path there (`/interaction/`).
    pub entry: String,
    /// Where the Home is asked whose session it is, if not at its address.
    #[serde(default)]
    pub identity: Option<String>,
}

/// Why something is not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Not {
    Asked,
    Nobody(&'static str),
    Full,
    Already,
    Now(String),
}

impl From<Unknown> for Not {
    fn from(e: Unknown) -> Self {
        match e {
            Unknown::Nobody => Self::Nobody("No such device"),
            Unknown::Now(why) => Self::Now(why),
        }
    }
}

/// What an app asks with.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Ask {
    challenge: String,
    label: String,
    device: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    Waiting,
    Accepted,
    Refused,
}

#[derive(Debug)]
struct Waits {
    label: String,
    device: String,
    stands: Stands,
    until: Instant,
    /// The same, as the app is told it.
    ends: i64,
}

/// Those that wait.
#[derive(Debug, Default)]
pub(crate) struct Asks(Mutex<HashMap<String, Waits>>);

impl Asks {
    fn open(&self) -> std::sync::MutexGuard<'_, HashMap<String, Waits>> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        all.retain(|_, one| one.until > now);
        all
    }

    /// An app asks to be a device. It is told where the person decides.
    pub(crate) fn ask(
        &self,
        grants: &Grants,
        person: i64,
        entry: &str,
        ask: Ask,
    ) -> Result<Value, Not> {
        let Ask {
            challenge,
            label,
            device,
        } = ask;
        let long = label.chars().count();
        let plain = (1..=64).contains(&long) && !label.chars().any(char::is_control);
        if !is_name(&challenge) || !plain || !DEVICES.contains(&device.as_str()) {
            return Err(Not::Asked);
        }
        let origin = grants.now(person)?.origin;
        let mut all = self.open();
        if !all.contains_key(&challenge) {
            if grants.has(&challenge) {
                return Err(Not::Already);
            }
            if all.len() >= WAITING {
                return Err(Not::Full);
            }
            let wait = i64::try_from(WAIT.as_secs()).unwrap_or_default();
            let one = Waits {
                label,
                device,
                stands: Stands::Waiting,
                until: Instant::now() + WAIT,
                ends: now() + wait,
            };
            all.insert(challenge.clone(), one);
        }
        let ends = all.get(&challenge).map(|one| one.ends);
        Ok(json!({"code": code(&challenge), "expires": ends,
            "page": format!("{}{entry}pair?device={challenge}", origin)}))
    }

    /// What the person sees before they decide.
    pub(crate) fn waiting(&self, challenge: &str) -> Result<Value, Not> {
        let all = self.open();
        let one = all.get(challenge).filter(|o| o.stands == Stands::Waiting);
        let one = one.ok_or(NOBODY)?;
        Ok(json!({"label": one.label, "device": one.device, "code": code(challenge)}))
    }

    /// What the person decided. It is theirs before the app is told.
    pub(crate) fn decide(
        &self,
        grants: &Grants,
        person: i64,
        challenge: &str,
        accept: bool,
    ) -> Result<Value, Not> {
        // Who is not let in any more lets in no app.
        let authority = grants.now(person)?;
        let mut all = self.open();
        let one = all.get_mut(challenge);
        let one = one.filter(|o| o.stands == Stands::Waiting).ok_or(NOBODY)?;
        one.stands = if accept {
            grants.accept(&authority, challenge, &one.label, &one.device)?;
            Stands::Accepted
        } else {
            Stands::Refused
        };
        Ok(json!({ "state": if accept { "accepted" } else { "refused" } }))
    }

    /// The app learns, once, what was decided. Who asks shows the secret.
    pub(crate) fn claim(
        &self,
        grants: &Grants,
        person: i64,
        entry: &str,
        secret: &str,
    ) -> Result<Value, Not> {
        let challenge = sha256(secret);
        let mut all = self.open();
        let stands = all.get(&challenge).map(|one| one.stands);
        match stands.ok_or(NOBODY)? {
            Stands::Waiting => return Ok(json!({"state": "waiting"})),
            Stands::Refused => {
                all.remove(&challenge);
                return Ok(json!({"state": "refused"}));
            }
            Stands::Accepted => {}
        }
        let (origin, expires) = (grants.now(person)?.origin, grants.expires(&challenge)?);
        all.remove(&challenge);
        Ok(
            json!({"state": "accepted", "origin": origin, "grant_id": challenge,
            "prefix": entry.trim_end_matches('/'), "expires": expires}),
        )
    }
}

const NOBODY: Not = Not::Nobody("Nobody waits with this code");

/// What names a device: a digest.
pub(crate) fn is_name(text: &str) -> bool {
    let of = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    text.len() == 64 && text.bytes().all(of)
}

/// Six digits that both sides work out, for the person to compare.
fn code(challenge: &str) -> String {
    let digest = sha256(format!("daimonapp-code:{challenge}"));
    let of = |rest: u64, digit: char| {
        (rest * 16 + u64::from(digit.to_digit(16).unwrap_or(0))) % 1_000_000
    };
    format!("{:06}", digest.chars().fold(0, of))
}

/// Why it is not the person who is at the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Who {
    /// They have to sign in.
    Nobody,
    /// It is somebody else.
    Other,
    /// The Home does not say it now, and why.
    Now(String),
}

/// The token of what the person does in their browser, if the session of the
/// Home that its cookies have is theirs.
pub(crate) async fn person(
    home: &Accepts,
    authority: &Authority,
    cookies: &str,
) -> Result<String, Who> {
    let session = (cookies.split(';')).find_map(|c| c.trim().strip_prefix("__Host-home="));
    let session = session.filter(|s| crate::grants::is_secret(s));
    let session = session.ok_or(Who::Nobody)?;
    let unknown = |e: reqwest::Error| Who::Now(e.without_url().to_string());
    let at = home.identity.as_ref().unwrap_or(&authority.origin);
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(ASKS)
        .build()
        .map_err(unknown)?;
    let asked = http
        .get(format!("{at}/access/identity"))
        .header("cookie", format!("__Host-home={session}"))
        .header("accept", "application/json");
    let mut answer = asked.send().await.map_err(unknown)?;
    let status = answer.status().as_u16();
    let mut body = Vec::new();
    while let Some(part) = answer.chunk().await.map_err(unknown)? {
        body.extend_from_slice(&part);
        if body.len() > SAYS {
            return Err(Who::Now("the Home says too much".into()));
        }
    }
    let said: Value = serde_json::from_slice(&body).map_err(|e| Who::Now(e.to_string()))?;
    match status {
        200 => {}
        // Only its own word that nobody is signed in offers to sign in.
        401 if said["detail"] == "human_browser_required" => return Err(Who::Nobody),
        other => return Err(Who::Now(format!("the Home answered {other}"))),
    }
    if (said["expires"].as_i64()).ok_or_else(|| Who::Now("it has no end".into()))? <= now() {
        return Err(Who::Nobody);
    }
    let is = said["contract"] == "dm.home-session/v1"
        && said["origin"] == authority.origin.as_str()
        && said["actor"]["kind"] == "human"
        && said["actor"]["ref"] == authority.human_ref.as_str();
    if is {
        let of = format!("shared-conversation:{}:{session}", authority.binding);
        Ok(sha256(of))
    } else {
        Err(Who::Other)
    }
}

#[cfg(test)]
#[path = "../tests/unit/accept.rs"]
mod tests;
