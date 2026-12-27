//! The account's OAuth access token, as the bridge sends it to Code Assist.
//!
//! agy keeps the account's token in `HOME/.gemini/antigravity-cli/
//! antigravity-oauth-token` (`{"token": {access_token, refresh_token, expiry,
//! ...}, "auth_method": "consumer", ...}`) and refreshes it there while it
//! runs. The bridge reads that file at every request and never writes it, nor
//! copies it anywhere: while its access token is fresh, that is the one sent.
//! Once it is not, the bridge refreshes it itself with agy's own OAuth client
//! (`--option oauth-client=FILE`, see the README), at Google's token endpoint,
//! and keeps the new access token in memory only, for that refresh token.
//! Without a client an expired token is a clear health error, and running
//! agy once on the same HOME refreshes the file.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Google's OAuth token endpoint: the only one the bridge may refresh at.
pub const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// A token this close to its expiry is not used: it is refreshed ahead, so
/// that no turn meets an expired one.
const MARGIN_MS: u64 = 300_000;
/// The largest token or client file read.
const MAX_FILE: u64 = 64 * 1024;

/// Where agy keeps the token of the account whose HOME this is.
pub fn token_file(home: &Path) -> PathBuf {
    home.join(".gemini/antigravity-cli/antigravity-oauth-token")
}

/// agy's OAuth client, read from a private file of this user:
/// `{"client_id": "...", "client_secret": "..."}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthClient {
    /// Its id.
    pub id: String,
    /// Its secret (an installed application's; not a credential of the account).
    pub secret: String,
}

impl OAuthClient {
    /// Reads it; the file must be this user's and private (no group or other
    /// permission).
    pub fn load(path: &Path) -> Result<Self, String> {
        let v: Value = serde_json::from_slice(&private(path)?)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        match (s("client_id"), s("client_secret")) {
            (Some(id), Some(secret)) => Ok(Self { id, secret }),
            _ => Err(format!(
                "{}: needs client_id and client_secret",
                path.display()
            )),
        }
    }
}

/// The bytes of a file only this user can read or write.
pub fn private(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let of = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let file = std::fs::File::open(path).map_err(|e| of(&e))?;
    let info = file.metadata().map_err(|e| of(&e))?;
    let mine = std::fs::metadata("/proc/self").map(|m| m.uid()).ok();
    if !info.is_file() || Some(info.uid()) != mine || info.permissions().mode() & 0o077 != 0 {
        return Err(of(&"must be a file of this user that nobody else can read"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| of(&e))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(of(&"too large"));
    }
    Ok(bytes)
}

/// What the token file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// The access token.
    pub access: String,
    /// The refresh token, if any.
    pub refresh: Option<String>,
    /// Its expiry, milliseconds since the epoch, if it names one.
    pub expiry: Option<u64>,
}

/// Reads agy's token file (`{"token": {...}}`, or the token itself).
pub fn read_stored(path: &Path) -> Result<Stored, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let v: Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    let t = if v["token"].is_object() {
        &v["token"]
    } else {
        &v
    };
    let access = t["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{}: no access_token", path.display()))?;
    Ok(Stored {
        access: access.into(),
        refresh: t["refresh_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(String::from),
        expiry: t["expiry"].as_str().and_then(rfc3339_ms),
    })
}

/// Milliseconds since the epoch of an RFC 3339 time
/// (`2026-12-20T02:59:21.641670495Z`, or with an offset `-03:00`).
pub fn rfc3339_ms(time: &str) -> Option<u64> {
    let (date, rest) = time.split_once(['T', 't', ' '])?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    if d.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, offset_s) = if let Some(c) = rest.strip_suffix(['Z', 'z']) {
        (c, 0i64)
    } else {
        let at = rest.rfind(['+', '-'])?;
        let (c, off) = rest.split_at(at);
        let sign = if off.starts_with('-') { -1 } else { 1 };
        let (h, mi) = off[1..].split_once(':')?;
        (
            c,
            sign * (h.parse::<i64>().ok()? * 3600 + mi.parse::<i64>().ok()? * 60),
        )
    };
    let (hms, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let mut t = hms.split(':');
    let (h, mi, s): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    if t.next().is_some() || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ms: i64 = format!("{fraction:0<3}")[..3].parse().ok()?;
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + s - offset_s;
    u64::try_from(secs * 1000 + ms).ok()
}

/// Milliseconds since the epoch, now.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Where the access token in use came from (for the health report).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// agy's file, still fresh.
    File,
    /// A refresh the bridge made earlier, for the same refresh token.
    Kept,
    /// A refresh the bridge made now.
    Refreshed,
}

struct Kept {
    refresh: String,
    /// The file's access token that Code Assist refused, if any: while the
    /// file still holds it, this one is used instead.
    replaced: Option<String>,
    access: String,
    expiry: u64,
}

/// The token of one account, read anew at every use.
pub struct TokenSource {
    file: PathBuf,
    client: Option<OAuthClient>,
    token_url: String,
    http: reqwest::blocking::Client,
    kept: Mutex<Option<Kept>>,
}

impl TokenSource {
    /// The token of the account whose agy file is `file`.
    pub fn new(
        file: PathBuf,
        client: Option<OAuthClient>,
        token_url: &str,
    ) -> Result<Self, String> {
        crate::bridge::allowed_url(token_url, GOOGLE_TOKEN_URL)?;
        let http = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            file,
            client,
            token_url: token_url.into(),
            http,
            kept: Mutex::new(None),
        })
    }

    /// A fresh access token. `failed`: the one Code Assist just refused, which
    /// is not given again.
    pub fn access(&self, failed: Option<&str>) -> Result<(String, Origin), String> {
        let stored = read_stored(&self.file)?;
        let now = now_ms();
        let fresh = |expiry: Option<u64>| expiry.is_none_or(|e| e > now + MARGIN_MS);
        let refused = {
            let kept = self
                .kept
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            kept.as_ref()
                .is_some_and(|k| k.replaced.as_deref() == Some(stored.access.as_str()))
        };
        if fresh(stored.expiry) && failed != Some(stored.access.as_str()) && !refused {
            return Ok((stored.access, Origin::File));
        }
        let refresh = stored.refresh.ok_or_else(|| {
            "the token of agy has expired and holds no refresh token: sign in with agy on this HOME"
                .to_string()
        })?;
        let mut kept = self
            .kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(k) = kept.as_ref().filter(|k| {
            k.refresh == refresh && k.expiry > now + MARGIN_MS && failed != Some(k.access.as_str())
        }) {
            return Ok((k.access.clone(), Origin::Kept));
        }
        let client = self.client.as_ref().ok_or_else(|| {
            "the token of agy has expired and the bridge has no OAuth client to refresh it \
             (--option oauth-client=FILE); running agy once on this HOME refreshes it"
                .to_string()
        })?;
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
            ("client_id", client.id.as_str()),
            ("client_secret", client.secret.as_str()),
        ];
        let body = form_encode(&form);
        let r = self
            .http
            .post(&self.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .map_err(|e| format!("token refresh: {e}"))?;
        let status = r.status().as_u16();
        let v: Value = r.json().unwrap_or(Value::Null);
        if status != 200 {
            let error = v["error"].as_str().unwrap_or("no reason given");
            return Err(format!(
                "token refresh refused ({status} {error}){}",
                if error == "invalid_grant" {
                    ": the account must sign in again with agy"
                } else {
                    ""
                }
            ));
        }
        let access = v["access_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("token refresh: no access_token")?;
        let expiry = now + v["expires_in"].as_u64().unwrap_or(3600) * 1000;
        let replaced = failed
            .filter(|f| *f == stored.access)
            .map(String::from)
            .or_else(|| kept.as_ref().and_then(|k| k.replaced.clone()));
        *kept = Some(Kept {
            refresh,
            replaced,
            access: access.into(),
            expiry,
        });
        Ok((access.into(), Origin::Refreshed))
    }
}

fn form_encode(pairs: &[(&str, &str)]) -> String {
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

#[cfg(test)]
#[path = "../tests/unit/token.rs"]
mod tests;
