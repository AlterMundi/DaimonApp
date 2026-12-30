//! An app becomes a device of the person: it asks, they accept it in their Home, and it speaks as
//! them. The secret that opens the door is made here and is never sent before it is accepted.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::client::{Answer, Client, Device, Error, agent, answered, unread};

/// An app that asks. It can be kept while the person is in their browser: it holds the secret, so
/// only where the app keeps its credential.
#[derive(Clone, Serialize, Deserialize)]
pub struct Asking {
    /// The person's home, as the scheme, the host and the path of their conversations.
    pub home: String,
    secret: String,
}

/// What the person decided.
#[derive(Debug)]
pub enum Decision {
    /// Nothing yet.
    Waiting,
    /// They said no.
    Refused,
    /// Nobody waits for this one any more: it is asked again.
    Gone,
    /// It is in.
    Accepted(Box<Device>),
}

/// The page where the person decides.
#[derive(Debug, Deserialize)]
struct Asked {
    page: String,
}

#[derive(Deserialize)]
struct Claimed {
    state: String,
    #[serde(default)]
    origin: String,
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    expires: i64,
}

impl Asking {
    /// Starts to ask at a home, named as a person does: `ada.example`, or its whole address.
    ///
    /// # Errors
    /// That is not an address, or nothing random can be had.
    pub fn new(home: &str) -> Result<Self, Error> {
        let mut secret = [0; 32];
        getrandom::fill(&mut secret).map_err(|e| Error::Unavailable(e.to_string()))?;
        Ok(Self {
            home: address(home)?,
            secret: URL_SAFE_NO_PAD.encode(secret),
        })
    }

    fn challenge(&self) -> String {
        format!("{:x}", Sha256::digest(&self.secret))
    }

    /// Six digits that the page shows too: the same ones say that it is this app.
    #[must_use]
    pub fn code(&self) -> String {
        let digest = Sha256::digest(format!("daimonapp-code:{}", self.challenge()));
        let number = digest.iter().fold(0_u64, |rest, byte| {
            (rest * 256 + u64::from(*byte)) % 1_000_000
        });
        format!("{number:06}")
    }

    /// Asks, with the name and the kind (`phone`, `tablet`, `desktop`) of the device. It gives the
    /// page to open.
    ///
    /// # Errors
    /// The home does not answer, or it names a page that is not its own.
    pub async fn ask(&self, label: &str, device: &str) -> Result<String, Error> {
        let body = json!({ "challenge": self.challenge(), "label": label, "device": device });
        let asked: Asked = self.post("ask", &body).await.map_err(unread)?;
        if asked.page.starts_with(&format!("{}/", self.home)) {
            Ok(asked.page)
        } else {
            Err(Error::Refused("the page is of another home".into()))
        }
    }

    /// What the person decided.
    ///
    /// # Errors
    /// The home does not answer now.
    pub async fn decision(&self) -> Result<Decision, Error> {
        let claimed: Claimed = match self.post("claim", &json!({ "secret": self.secret })).await {
            Ok(claimed) => claimed,
            // The answer is given once. If it was given and lost, the door is open already.
            Err(Answer::Failed(status, _)) if status == reqwest::StatusCode::NOT_FOUND => {
                let device = self.device(self.home.clone(), String::new(), 0);
                return match Client::new(device.clone())?.descriptor().await {
                    Ok(_) => Ok(Decision::Accepted(Box::new(device))),
                    Err(Error::AccessEnded(_)) => Ok(Decision::Gone),
                    Err(e) => Err(e),
                };
            }
            Err(e) => return Err(unread(e)),
        };
        Ok(match claimed.state.as_str() {
            "accepted" => {
                let base = format!("{}{}", claimed.origin, claimed.prefix);
                if base != self.home {
                    return Err(Error::Refused("the access is of another home".into()));
                }
                let device = self.device(claimed.origin, claimed.prefix, claimed.expires);
                Decision::Accepted(Box::new(device))
            }
            "refused" => Decision::Refused,
            _ => Decision::Waiting,
        })
    }

    fn device(&self, origin: String, prefix: String, expires: i64) -> Device {
        // the origin is the scheme and the host; the rest is the prefix
        let (origin, prefix) = if prefix.is_empty() {
            let host = origin.find("://").map_or(0, |at| at + 3);
            let at = origin[host..].find('/').map_or(origin.len(), |n| host + n);
            (origin[..at].to_owned(), origin[at..].to_owned())
        } else {
            (origin, prefix)
        };
        let csrf = Sha256::digest(format!("daimonapp-csrf:{}", self.challenge()));
        Device::of_app(
            origin,
            prefix,
            expires,
            &self.secret,
            URL_SAFE_NO_PAD.encode(csrf),
        )
    }

    async fn post<T: serde::de::DeserializeOwned>(
        &self,
        what: &str,
        body: &serde_json::Value,
    ) -> Result<T, Answer> {
        let http = agent().map_err(|e| Answer::Unread(e.to_string()))?;
        let url = format!("{}/api/gateway/v1/devices/{what}", self.home);
        let origin = self.device(self.home.clone(), String::new(), 0).origin;
        answered(http.post(url).header("origin", origin).json(body)).await
    }
}

impl std::fmt::Debug for Asking {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Asking")
            .field("home", &self.home)
            .finish_non_exhaustive()
    }
}

/// The address of a home from what a person writes or a link names.
fn address(said: &str) -> Result<String, Error> {
    let bad = || Error::Refused("this is not the address of a home".into());
    let said = said.trim();
    let whole = if said.contains("://") {
        said.to_owned()
    } else {
        format!("https://{said}")
    };
    let url = reqwest::Url::parse(&whole).map_err(|_| bad())?;
    let host = url.host_str().ok_or_else(bad)?;
    // without encryption only on this same machine: a test or an own installation
    let here = matches!(host, "127.0.0.1" | "localhost" | "[::1]");
    let safe = url.scheme() == "https" || url.scheme() == "http" && here;
    if !safe
        || !url.username().is_empty()
        || url.password().is_some()
        || !(here || host.contains('.'))
    {
        return Err(bad());
    }
    let path = match url.path().trim_end_matches('/') {
        "" => "/interaction",
        path => path,
    };
    Ok(format!("{}{path}", url.origin().ascii_serialization()))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Done = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn a_home_is_named_as_a_person_does() -> Done {
        let same = "https://ada.example/interaction";
        for said in [
            "ada.example",
            " Ada.example/ ",
            "https://ada.example",
            "https://ada.example/interaction/",
        ] {
            assert_eq!(address(said)?, same, "{said}");
        }
        assert_eq!(
            address("http://127.0.0.1:8794/x")?,
            "http://127.0.0.1:8794/x"
        );
        for bad in [
            "",
            "ada",
            "http://ada.example",
            "https://a:b@ada.example",
            "ftp://ada.example",
        ] {
            assert!(address(bad).is_err(), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn both_sides_work_out_the_same_and_the_secret_is_not_shown() -> Done {
        let asking = Asking {
            home: "https://ada.example/interaction".into(),
            secret: "A".repeat(43),
        };
        // what dashboard/devices.py works out for the same challenge
        assert_eq!(asking.code(), "690421");
        let device = asking.device(asking.home.clone(), String::new(), 7);
        assert_eq!(device.origin, "https://ada.example");
        assert_eq!(device.prefix, "/interaction");
        let kept = serde_json::to_value(&device)?;
        assert_eq!(kept["csrf"], "bwzv2oHKg11w1lqA8STd5n5EFuCcLc21dYYgXGOxUU0");
        assert_eq!(
            kept["authorization"],
            format!("Companion {}", "A".repeat(43))
        );
        assert!(!format!("{asking:?}{device:?}").contains("AAAA"));
        let again: Device = serde_json::from_value(kept)?;
        assert_eq!(again.origin, device.origin);
        Ok(())
    }
}
