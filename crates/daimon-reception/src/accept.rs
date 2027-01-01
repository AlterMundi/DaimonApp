//! The person accepts an app as a device of theirs, in their own browser, and
//! sees and takes back the ones that they have.
//!
//! An app asks and is given nothing. Who decides is the person with the session
//! of their Home, which is asked each time; no device accepts, lists or takes
//! back another one. Who takes care of the door may accept one for them, with a
//! command on its machine and no other way. What waits does for half an hour.

use std::collections::BTreeMap;
use std::fs::{DirBuilder, File};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Unknown;
use crate::grants::{DEVICES, Grants, LIFE, lock, now, read, sha256, write};
use crate::permits::Authority;

/// How many may wait at once, and for how long, in seconds.
const WAITING: usize = 16;
const WAIT: i64 = 1_800;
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

/// One that asked, as it is kept. It has no secret: the name of its file is the
/// digest of the one that the app keeps.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Waits {
    label: String,
    device: String,
    /// Of whom and for which Home it was asked.
    authority: String,
    asked: i64,
    #[serde(default)]
    refused: bool,
}

/// Who lets one in for its person.
#[derive(Debug, Clone, Copy)]
pub struct Operator<'a> {
    /// Who they are, as the homes name them (`human:telegram:1`).
    pub operator: &'a str,
    /// Why, in words: kept as what was said.
    pub said: Option<&'a str>,
}

/// Who let an app in from outside its page, and when.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Approved {
    /// Who answers for it, as the command that started this one names them.
    operator: String,
    /// The user of the machine that ran it, which nobody has to say.
    user: u32,
    /// What was said of it, and no more than that.
    said: Option<String>,
    at: i64,
    label: String,
    device: String,
}

/// What came of accepting one from here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Chosen {
    /// This one is a device of the person now.
    Accepted(Value),
    /// It is not known which one: these wait.
    Choose(Vec<Value>),
    /// Nobody waits, or not with this code.
    Nobody,
}

/// Those that wait: a file for each one in the folder of the door, so that a
/// command of its machine sees them and a restart loses none.
#[derive(Debug, Clone)]
pub(crate) struct Asks(Option<PathBuf>);

/// Those of one person and Home, while nobody else changes them.
struct Open<'a> {
    grants: &'a Grants,
    authority: Authority,
    folder: PathBuf,
    all: BTreeMap<String, Waits>,
    _lock: File,
}

impl Asks {
    /// Under the folder of the door.
    pub(crate) fn new(state: Option<&Path>) -> Self {
        Self(state.map(Path::to_owned))
    }

    fn open<'a>(&self, grants: &'a Grants, person: i64) -> Result<Open<'a>, Not> {
        let state = self.0.as_ref().ok_or_else(|| Not::Now(NO_FOLDER.into()))?;
        // Who is not let in any more lets in no app.
        let authority = grants.now(person)?;
        let folder = state.join("asks");
        own_folder(&folder)?;
        let lock = lock(&folder.join("lock")).map_err(Unknown::from)?;
        lock.lock().map_err(Unknown::from)?;
        let (now, mut all) = (now(), BTreeMap::new());
        for one in std::fs::read_dir(&folder).map_err(Unknown::from)? {
            let path = one.map_err(Unknown::from)?.path();
            let Some(name) = named(&path) else { continue };
            let one: Waits = match read(&path) {
                Ok(one) => match serde_json::from_value(one.into()) {
                    Ok(one) => one,
                    Err(_) => continue,
                },
                Err(Unknown::Nobody) => continue,
                Err(why) => return Err(why.into()),
            };
            // One of later than now was written with another clock.
            if one.asked > now || one.asked + WAIT <= now {
                std::fs::remove_file(&path).map_err(Unknown::from)?;
            } else if one.authority == authority.digest() {
                all.insert(name, one);
            }
        }
        Ok(Open {
            grants,
            authority,
            folder,
            all,
            _lock: lock,
        })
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
        if !is_name(&challenge) || !is_plain(&label) || !DEVICES.contains(&device.as_str()) {
            return Err(Not::Asked);
        }
        let mut open = self.open(grants, person)?;
        let asked = if let Some(one) = open.all.get(&challenge) {
            one.asked
        } else {
            if grants.has(&challenge) {
                return Err(Not::Already);
            }
            if open.all.len() >= WAITING {
                return Err(Not::Full);
            }
            let one = Waits {
                label,
                device,
                authority: open.authority.digest(),
                asked: now(),
                refused: false,
            };
            open.keep(&challenge, one)?
        };
        Ok(json!({"code": code(&challenge), "expires": asked + WAIT,
            "page": format!("{}{entry}pair?device={challenge}", open.authority.origin)}))
    }

    /// What the person sees before they decide.
    pub(crate) fn waiting(
        &self,
        grants: &Grants,
        person: i64,
        challenge: &str,
    ) -> Result<Value, Not> {
        let open = self.open(grants, person)?;
        let one = open.waits(challenge).ok_or(NOBODY)?;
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
        let mut open = self.open(grants, person)?;
        let mut one = open.waits(challenge).ok_or(NOBODY)?.clone();
        if accept {
            grants.accept(&open.authority, challenge, &one.label, &one.device)?;
        } else {
            one.refused = true;
            open.keep(challenge, one)?;
        }
        Ok(json!({ "state": if accept { "accepted" } else { "refused" } }))
    }

    /// Those that wait now, the first that asked first.
    pub(crate) fn all(&self, grants: &Grants, person: i64) -> Result<Vec<Value>, Not> {
        Ok(self.open(grants, person)?.shown(None))
    }

    /// Who takes care of the door lets in, for its person, the one that waits
    /// with this code, or the only one that waits. It never chooses.
    pub(crate) fn approve(
        &self,
        grants: &Grants,
        person: i64,
        with: Option<&str>,
        by: &Operator<'_>,
    ) -> Result<Chosen, Not> {
        let of =
            |text: &str| !text.is_empty() && text.len() <= 256 && !text.contains(char::is_control);
        if !of(by.operator) || !by.said.is_none_or(of) {
            return Err(Not::Asked);
        }
        let open = self.open(grants, person)?;
        let mut which = (open.all.keys())
            .filter(|name| open.waits(name).is_some() && with.is_none_or(|w| code(name) == w));
        let (Some(name), None) = (which.next(), which.next()) else {
            let all = open.shown(with);
            return Ok(if all.is_empty() {
                Chosen::Nobody
            } else {
                Chosen::Choose(all)
            });
        };
        let one = open.waits(name).ok_or(NOBODY)?;
        let approved = Approved {
            operator: by.operator.to_owned(),
            user: me().map_err(Unknown::from)?,
            said: by.said.map(str::to_owned),
            at: now(),
            label: one.label.clone(),
            device: one.device.clone(),
        };
        // Who did it is written before it is done: no device is in without it.
        self.write_who(grants, name, &approved)?;
        grants.accept(&open.authority, name, &one.label, &one.device)?;
        Ok(Chosen::Accepted(open.show(name, one)))
    }

    fn write_who(&self, grants: &Grants, name: &str, who: &Approved) -> Result<(), Not> {
        let state = self.0.as_ref().ok_or_else(|| Not::Now(NO_FOLDER.into()))?;
        let folder = state.join("approved");
        own_folder(&folder)?;
        // Those of devices that are gone long ago.
        for old in std::fs::read_dir(&folder).map_err(Unknown::from)?.flatten() {
            let path = old.path();
            let gone = named(&path).is_some_and(|name| !grants.has(&name))
                && approved(&path).is_some_and(|one| one.at + LIFE < who.at);
            if gone {
                let _ = std::fs::remove_file(&path);
            }
        }
        write(&folder.join(format!("{name}.json")), &object(who))?;
        Ok(())
    }

    /// Who let this device in, if it was not its person on the page.
    pub(crate) fn who(&self, name: &str) -> Option<Value> {
        let path = self.0.as_ref()?.join(format!("approved/{name}.json"));
        let one = approved(&path)?;
        Some(json!({"operator": one.operator, "user": one.user, "said": one.said, "at": one.at}))
    }

    /// The devices that have access now, and how each one that its person did not
    /// accept came in.
    pub(crate) fn list(&self, grants: &Grants, person: i64) -> Result<Vec<Value>, Unknown> {
        let mut all = grants.list(person)?;
        for one in &mut all {
            one["approved"] = self.who(one["id"].as_str().unwrap_or_default()).into();
        }
        Ok(all)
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
        let open = self.open(grants, person)?;
        let one = open.all.get(&challenge).ok_or(NOBODY)?;
        if open.waits(&challenge).is_some() {
            return Ok(json!({"state": "waiting"}));
        }
        let said = if one.refused {
            json!({"state": "refused"})
        } else {
            json!({"state": "accepted", "origin": open.authority.origin,
                "grant_id": challenge, "prefix": entry.trim_end_matches('/'),
                "expires": grants.expires(&challenge)?})
        };
        std::fs::remove_file(open.of(&challenge)).map_err(Unknown::from)?;
        Ok(said)
    }
}

impl Open<'_> {
    fn of(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.json"))
    }

    /// Writes one, and says when it asked.
    fn keep(&mut self, name: &str, one: Waits) -> Result<i64, Not> {
        write(&self.of(name), &object(&one))?;
        let asked = one.asked;
        self.all.insert(name.to_owned(), one);
        Ok(asked)
    }

    /// One that nobody decided on. That it was accepted is its grant, and is
    /// written nowhere else.
    fn waits(&self, name: &str) -> Option<&Waits> {
        let one = self.all.get(name)?;
        (!one.refused && !self.grants.has(name)).then_some(one)
    }

    fn show(&self, name: &str, one: &Waits) -> Value {
        json!({"code": code(name), "home": self.authority.origin, "label": one.label,
            "device": one.device, "asked": one.asked, "expires": one.asked + WAIT})
    }

    /// Those that wait, with this code if one is said.
    fn shown(&self, with: Option<&str>) -> Vec<Value> {
        let all = self.all.keys().filter_map(|name| {
            let one = self.waits(name)?;
            (with.is_none_or(|w| code(name) == w)).then(|| self.show(name, one))
        });
        let mut all: Vec<Value> = all.collect();
        all.sort_by_key(|one| one["asked"].as_i64());
        all
    }
}

const NO_FOLDER: &str = "the folder of the door is not said";

/// A folder that only the user of the door reads. Another user changes nothing
/// here: what it wrote the door would not read.
fn own_folder(path: &Path) -> Result<(), Unknown> {
    let made = DirBuilder::new().mode(0o700).create(path);
    if let Err(e) = made
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    if std::fs::metadata(path)?.uid() != me()? {
        let why = format!("{} is of another user", path.display());
        return Err(Unknown::Now(why));
    }
    Ok(())
}

/// The user that this runs as.
fn me() -> std::io::Result<u32> {
    Ok(std::fs::metadata("/proc/self")?.uid())
}

/// What a file is of, if it is of one that asked.
fn named(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?.strip_suffix(".json")?;
    is_name(name).then(|| name.to_owned())
}

fn approved(path: &Path) -> Option<Approved> {
    serde_json::from_value(read(path).ok()?.into()).ok()
}

fn object(of: &impl Serialize) -> Map<String, Value> {
    let value = serde_json::to_value(of).unwrap_or_default();
    value.as_object().cloned().unwrap_or_default()
}

/// A short name that somebody says.
fn is_plain(text: &str) -> bool {
    (1..=64).contains(&text.chars().count()) && !text.chars().any(char::is_control)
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
