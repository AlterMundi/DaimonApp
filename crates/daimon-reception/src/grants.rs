//! The devices of the person: who asks is one that they accepted in their Home.
//!
//! The credential is a secret that the app made and keeps. Here only its
//! SHA-256 is known, which is also the name of its grant: the same files, with
//! the same words, as the dashboard writes (`dashboard/devices.py`), so a
//! device goes on through either door and is taken back in both.

use std::fs::{File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};

use crate::permits::{Authority, Permits};

/// How long an app that is not used keeps its access, in seconds.
pub(crate) const LIFE: i64 = 30 * 86_400;
/// What an app may say that it is.
pub(crate) const DEVICES: [&str; 4] = ["phone", "tablet", "desktop", "headset"];
/// The largest grant that is read.
const MAX: u64 = 65_536;

/// Where the grants are, and where it is said for whom and for what they stand.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grants {
    /// The folder of the grants.
    pub folder: PathBuf,
    /// The settings that say it, with each thing that is asked.
    pub settings: Permits,
}

/// An app of the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// The name of its grant.
    pub id: String,
    /// The person, as an app tells one from another.
    pub person: String,
    /// What it is called, as the person accepted it.
    pub(crate) label: String,
    /// What it is (`phone`), as the person accepted it.
    pub kind: String,
    /// What its person may do now, and so it.
    pub authority: Authority,
    /// What it says with each thing that it gives.
    pub(crate) token: String,
}

/// Why it is not known who asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unknown {
    /// It is no device of the person, or not any more.
    Nobody,
    /// The grants cannot be read or written now, and why.
    Now(String),
}

impl From<std::io::Error> for Unknown {
    fn from(e: std::io::Error) -> Self {
        Self::Now(e.to_string())
    }
}

impl Grants {
    /// Whose device has this credential (`Companion` and its secret), if it has
    /// access now. That it was used is written once a day.
    pub fn device(&self, human: i64, authorization: &str) -> Result<Device, Unknown> {
        let secret = authorization
            .split_once(' ')
            .filter(|(kind, _)| kind.eq_ignore_ascii_case("companion"))
            .map(|(_, secret)| secret)
            .filter(|s| is_secret(s))
            .ok_or(Unknown::Nobody)?;
        let id = sha256(secret);
        let path = self.folder.join(format!("{id}.json"));
        let authority = self.now(human)?;
        let grant = alive(&authority, &path)?;
        if expires(&grant) < now() + LIFE - 86_400 {
            self.used(&authority, &path)?;
        }
        let text = |name: &str| grant.get(name).and_then(Value::as_str);
        Ok(Device {
            id,
            label: text("label").unwrap_or_default().to_owned(),
            kind: text("device").unwrap_or_default().to_owned(),
            token: text("csrf").unwrap_or_default().to_owned(),
            person: sha256(format!("daimonapp-person:{}", authority.digest())),
            authority,
        })
    }

    /// Whose Home it is now, which application, and what the person can, if they
    /// are let in.
    pub(crate) fn now(&self, human: i64) -> Result<Authority, Unknown> {
        self.settings.now(human)
    }

    /// Writes that it was used today. One that was taken back meanwhile is
    /// never written again.
    fn used(&self, authority: &Authority, path: &Path) -> Result<(), Unknown> {
        let lock = self.lock()?;
        match lock.try_lock() {
            Ok(()) => {}
            // Somebody changes them now: the next request writes it.
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
        let mut grant = alive(authority, path)?;
        grant.insert("expires".into(), (now() + LIFE).into());
        write(path, &grant)
    }

    /// Who changes the grants, one at a time, here and in the dashboard.
    fn lock(&self) -> std::io::Result<File> {
        lock(&self.folder.join("owner-mutation.lock"))
    }

    fn of(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.json"))
    }

    /// Whether one was accepted with this name.
    pub(crate) fn has(&self, name: &str) -> bool {
        std::fs::symlink_metadata(self.of(name)).is_ok()
    }

    /// The person accepts a device. It keeps no permission: whose it is, for which
    /// Home, and who let it in for them if it was not themselves.
    pub(crate) fn accept(
        &self,
        authority: &Authority,
        name: &str,
        label: &str,
        device: &str,
        approved: Option<&Value>,
    ) -> Result<(), Unknown> {
        let lock = self.lock()?;
        lock.lock()?;
        let grant = json!({
            "schema": "telecodex.companion-grant/v1", "kind": "app", "scope": "interaction_only",
            "label": label, "device": device, "human": authority.person, "authority": authority.digest(),
            "made": now(), "expires": now() + LIFE, "csrf": token(name),
        });
        let mut grant = grant.as_object().cloned().unwrap_or_default();
        if let Some(approved) = approved {
            grant.insert("approved".into(), approved.clone());
        }
        write(&self.of(name), &grant)
    }

    /// What an app is told of its access.
    pub(crate) fn expires(&self, name: &str) -> Result<i64, Unknown> {
        Ok(expires(&read(&self.of(name))?))
    }

    /// The devices that have access now, the last used first, and how each one that
    /// its person did not accept came in.
    pub(crate) fn list(&self, human: i64) -> Result<Vec<Value>, Unknown> {
        let (authority, mut all) = (self.now(human)?, Vec::new());
        for one in std::fs::read_dir(&self.folder)? {
            let path = one?.path();
            let name = path.file_stem().and_then(|n| n.to_str());
            let Some(name) = name.filter(|_| path.extension().is_some_and(|e| e == "json")) else {
                continue;
            };
            let grant = match alive(&authority, &path) {
                Ok(grant) => grant,
                Err(Unknown::Nobody) => continue,
                Err(now) => return Err(now),
            };
            let last = expires(&grant);
            all.push((
                last,
                json!({"id": name, "label": grant["label"], "device": grant["device"],
                    "made": grant["made"], "used": last - LIFE, "expires": last,
                    "approved": grant.get("approved")}),
            ));
        }
        all.sort_by_key(|(last, _)| -last);
        Ok(all.into_iter().map(|(_, one)| one).collect())
    }

    /// The person takes a device back. Its next request finds nothing.
    pub(crate) fn remove(&self, human: i64, name: &str) -> Result<(), Unknown> {
        let authority = self.now(human)?;
        let lock = self.lock()?;
        lock.lock()?;
        let path = self.of(name);
        alive(&authority, &path)?;
        std::fs::remove_file(&path)?;
        File::open(&self.folder)?.sync_all()?;
        Ok(())
    }
}

/// A grant that stands now: of this person, and for this application of this Home.
fn alive(authority: &Authority, path: &Path) -> Result<Map<String, Value>, Unknown> {
    let grant = read(path)?;
    let text = |name: &str| grant.get(name).and_then(Value::as_str);
    let whole = |name: &str| grant.get(name).is_some_and(Value::is_i64);
    let is = text("schema") == Some("telecodex.companion-grant/v1")
        && text("kind") == Some("app")
        && text("scope") == Some("interaction_only")
        && grant.get("human").and_then(Value::as_i64) == Some(authority.person)
        && text("authority") == Some(&authority.digest())
        && text("device").is_some_and(|d| DEVICES.contains(&d))
        && text("label").is_some()
        && text("csrf").is_some_and(is_secret)
        && whole("made")
        && whole("expires");
    if is { Ok(grant) } else { Err(Unknown::Nobody) }
}

/// What an app says with each thing that it gives: it works it out too, so it is
/// never sent to it.
fn token(name: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(format!("daimonapp-csrf:{name}")))
}

/// What one holds while it changes what is beside it.
pub(crate) fn lock(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
}

/// Writes one whole or not at all. Who writes has the lock of its folder.
pub(crate) fn write(path: &Path, what: &Map<String, Value>) -> Result<(), Unknown> {
    let folder = path.parent().unwrap_or(Path::new("."));
    let beside = folder.join(format!(".write-{}", std::process::id()));
    let _ = std::fs::remove_file(&beside);
    let mut file = (OpenOptions::new().write(true).create_new(true))
        .mode(0o600)
        .open(&beside)?;
    file.write_all(Value::from(what.clone()).to_string().as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&beside, path)?;
    File::open(folder)?.sync_all()?;
    Ok(())
}

/// A grant, or one that asks for it: a file of this user that nobody else reads.
pub(crate) fn read(path: &Path) -> Result<Map<String, Value>, Unknown> {
    let about = match std::fs::symlink_metadata(path) {
        Ok(about) => about,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Unknown::Nobody),
        Err(e) => return Err(e.into()),
    };
    let mine = std::fs::metadata("/proc/self")?.uid();
    if !about.is_file() || about.uid() != mine || about.mode() & 0o077 != 0 || about.len() > MAX {
        return Err(Unknown::Nobody);
    }
    let mut text = String::new();
    match File::open(path) {
        Ok(file) => file.take(MAX).read_to_string(&mut text)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Unknown::Nobody),
        Err(e) => return Err(e.into()),
    };
    serde_json::from_str(&text).map_err(|_| Unknown::Nobody)
}

/// 32 bytes in base64 for addresses, without its end.
pub(crate) fn is_secret(text: &str) -> bool {
    let of = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    text.len() == 43 && text.bytes().all(of)
}

pub(crate) fn sha256(of: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(of.as_ref()))
}

fn expires(grant: &Map<String, Value>) -> i64 {
    (grant.get("expires").and_then(Value::as_i64)).unwrap_or_default()
}

pub(crate) fn now() -> i64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |t| i64::try_from(t.as_secs()).unwrap_or(i64::MAX))
}

#[cfg(test)]
#[path = "../tests/unit/grants.rs"]
mod tests;
