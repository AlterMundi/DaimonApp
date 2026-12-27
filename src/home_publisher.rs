//! Per-topic registration of the scoped Home publisher MCP tool for native
//! Codex threads.
//!
//! The owner selects one private grants directory for this Gateway's forum
//! chat. A topic is opted in only while `<grants>/<topic>.json` holds that
//! topic's owner-enrolled publisher credential. Without it the thread request
//! is unchanged. The thread receives only the credential path; the publisher
//! reads the grant on each call and the receiving boundary authorizes it.
use crate::models::SessionKey;
use anyhow::{Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    io::Read,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub const SERVER: &str = "home_publisher";
const CREDENTIAL: &str = "daimon.home-topic-publisher/v1";

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HomePublisherSelection {
    /// The forum chat whose topics may hold grants.
    pub chat_id: i64,
    /// Absolute interpreter and adapter (`adapters/home/home_publisher_mcp.py`).
    pub command: Vec<String>,
    /// Receiving Gateway origin: HTTPS, or HTTP on loopback.
    pub base: String,
    /// Owner-private directory of per-topic credentials.
    pub grants: PathBuf,
}

impl HomePublisherSelection {
    pub fn validate(&self) -> Result<()> {
        let base_ok = self.base.len() <= 2048
            && !self.base.contains(['?', '#', '@', '\0'])
            && (self.base.starts_with("https://")
                || ["http://127.0.0.1:", "http://[::1]:"]
                    .iter()
                    .any(|prefix| self.base.starts_with(prefix)));
        if self.chat_id == 0
            || self.command.is_empty()
            || self.command.len() > 8
            || !Path::new(&self.command[0]).is_absolute()
            || self
                .command
                .iter()
                .any(|arg| arg.is_empty() || arg.len() > 4096 || arg.contains('\0'))
            || !base_ok
            || !self.grants.is_absolute()
        {
            bail!("Invalid Home publisher selection");
        }
        Ok(())
    }

    /// Thread config overrides that register the tool for this conversation,
    /// or None when the topic holds no current grant.
    pub fn codex_overrides(
        &self,
        key: SessionKey,
        home: &Path,
        now: i64,
    ) -> Option<Map<String, Value>> {
        if key.chat_id != self.chat_id || key.thread_id <= 0 || !home.is_absolute() {
            return None;
        }
        let credential = self.grants.join(format!("{}.json", key.thread_id));
        current_grant(&credential, now)?;
        let mut args = vec![
            "-i".to_owned(),
            "PATH=/usr/bin:/bin".to_owned(),
            format!("HOME={}", home.to_str()?),
        ];
        args.extend(self.command.iter().cloned());
        args.extend([
            "--base".to_owned(),
            self.base.clone(),
            "--credential".to_owned(),
            credential.to_str()?.to_owned(),
        ]);
        let mut overrides = Map::new();
        overrides.insert(
            format!("mcp_servers.{SERVER}.command"),
            json!("/usr/bin/env"),
        );
        overrides.insert(format!("mcp_servers.{SERVER}.args"), json!(args));
        Some(overrides)
    }
}

/// An owner-only regular credential naming one topic, not yet expired.
fn current_grant(path: &Path, now: i64) -> Option<()> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let info = file.metadata().ok()?;
    if !info.is_file()
        || info.uid() != unsafe { libc::geteuid() }
        || info.mode() & 0o077 != 0
        || info.nlink() != 1
        || info.len() > 4096
    {
        return None;
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let topic = value.get("topic").and_then(Value::as_str)?;
    (value.get("schema").and_then(Value::as_str) == Some(CREDENTIAL)
        && topic.len() == 24
        && topic
            .bytes()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        && value.get("authorization").is_some_and(Value::is_string)
        // None: it stands until it is revoked.
        && value
            .get("expires")
            .is_none_or(|expires| expires.as_i64().is_some_and(|expires| expires > now)))
    .then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn selection(grants: &Path) -> HomePublisherSelection {
        HomePublisherSelection {
            chat_id: -100,
            command: vec![
                "/usr/bin/python3".into(),
                "/release/adapters/home/home_publisher_mcp.py".into(),
            ],
            base: "http://127.0.0.1:8080".into(),
            grants: grants.to_path_buf(),
        }
    }

    fn grant(path: &Path, expires: i64, mode: u32) {
        std::fs::write(
            path,
            json!({"schema": CREDENTIAL, "topic": "a".repeat(24),
                   "authorization": format!("HomePublisher {}", "S".repeat(43)), "expires": expires})
            .to_string(),
        )
        .unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn registers_only_a_granted_topic_of_the_selected_chat() {
        let dir = tempfile::tempdir().unwrap();
        let selected = selection(dir.path());
        selected.validate().unwrap();
        let home = Path::new("/home/fixture");
        let topic = SessionKey {
            chat_id: -100,
            thread_id: 63,
        };
        // No grant: no override at all.
        assert!(selected.codex_overrides(topic, home, 1_000).is_none());
        let path = dir.path().join("63.json");
        grant(&path, 2_000, 0o600);
        // One with no end stands until it is revoked.
        let mut lasting: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        lasting.as_object_mut().unwrap().remove("expires");
        std::fs::write(&path, lasting.to_string()).unwrap();
        assert!(selected.codex_overrides(topic, home, i64::MAX).is_some());
        grant(&path, 2_000, 0o600);
        let overrides = selected.codex_overrides(topic, home, 1_000).unwrap();
        assert_eq!(overrides.len(), 2);
        assert_eq!(
            overrides["mcp_servers.home_publisher.command"],
            "/usr/bin/env"
        );
        let args = overrides["mcp_servers.home_publisher.args"]
            .as_array()
            .unwrap();
        assert_eq!(args.last().unwrap(), path.to_str().unwrap());
        assert_eq!(args[2], "HOME=/home/fixture");
        // The thread sees the credential path, never the bearer.
        assert!(
            !Value::Object(overrides.clone())
                .to_string()
                .contains(&"S".repeat(43))
        );
        // Another topic or chat on the same host, the main conversation,
        // a stale grant or a readable file register nothing.
        assert!(
            selected
                .codex_overrides(
                    SessionKey {
                        chat_id: -100,
                        thread_id: 64
                    },
                    home,
                    1_000
                )
                .is_none()
        );
        assert!(
            selected
                .codex_overrides(
                    SessionKey {
                        chat_id: -200,
                        thread_id: 63
                    },
                    home,
                    1_000
                )
                .is_none()
        );
        assert!(
            selected
                .codex_overrides(
                    SessionKey {
                        chat_id: -100,
                        thread_id: 0
                    },
                    home,
                    1_000
                )
                .is_none()
        );
        assert!(selected.codex_overrides(topic, home, 2_000).is_none());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(selected.codex_overrides(topic, home, 1_000).is_none());
    }

    #[test]
    fn refuses_a_malformed_selection() {
        let dir = tempfile::tempdir().unwrap();
        for base in [
            "http://example.test",
            "https://gateway.test/?x",
            "http://127.0.0.1.evil:1",
        ] {
            let mut selected = selection(dir.path());
            selected.base = base.into();
            assert!(selected.validate().is_err(), "{base}");
        }
        let mut relative = selection(dir.path());
        relative.command = vec!["python3".into()];
        assert!(relative.validate().is_err());
    }
}
