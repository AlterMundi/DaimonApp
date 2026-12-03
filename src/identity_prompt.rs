//! Owner-selected standing identity, independent of native session history.
use std::{
    fs::OpenOptions,
    io::Read,
    os::unix::{fs::MetadataExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

const MAX_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdentityPromptConfig {
    being_ref: String,
    file: PathBuf,
    #[serde(default)]
    claude_topics: Vec<i64>,
    #[serde(default)]
    claude_all_topics: bool,
    #[serde(default)]
    claude_identity_first_topics: Vec<i64>,
    #[serde(default)]
    claude_matrix: bool,
}

pub(crate) struct StandingIdentity {
    pub text: String,
    pub identity_first: bool,
}

#[derive(Serialize)]
pub(crate) struct IdentityPreview<'a> {
    file: &'a Path,
    revision_sha256: String,
    position: &'static str,
    text: String,
}

impl IdentityPromptConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.being_ref.starts_with("dm:being:v1:")
                && self.file.is_absolute()
                && self.claude_topics.iter().all(|id| *id > 0)
                && self.claude_identity_first_topics.iter().all(
                    |id| *id > 0 && (self.claude_all_topics || self.claude_topics.contains(id))
                ),
            "Invalid standing identity selection"
        );
        Ok(())
    }

    fn selects_claude(&self, topic: Option<i64>) -> bool {
        match topic {
            Some(id) => id > 0 && (self.claude_all_topics || self.claude_topics.contains(&id)),
            None => self.claude_matrix,
        }
    }

    fn read(&self) -> Result<String> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.file)
            .context("Standing identity source unavailable")?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.is_file()
                && metadata.uid() == unsafe { libc::geteuid() }
                && metadata.mode() & 0o022 == 0,
            "Standing identity must be an owner-controlled regular file"
        );
        let mut text = String::new();
        file.take((MAX_BYTES + 1) as u64)
            .read_to_string(&mut text)?;
        ensure!(
            !text.trim().is_empty() && text.len() <= MAX_BYTES && !text.contains('\0'),
            "Invalid standing identity text"
        );
        Ok(text)
    }

    pub(crate) fn for_claude(
        &self,
        topic: Option<i64>,
        body: &Value,
    ) -> Result<Option<StandingIdentity>> {
        if !self.selects_claude(topic) {
            return Ok(None);
        }
        ensure!(
            body["beingRef"].as_str() == Some(self.being_ref.as_str()),
            "Standing identity source belongs to a different being"
        );
        Ok(Some(StandingIdentity {
            text: self.read()?,
            identity_first: self.identity_first(topic),
        }))
    }

    fn identity_first(&self, topic: Option<i64>) -> bool {
        topic.is_some_and(|id| self.claude_identity_first_topics.contains(&id))
    }

    pub(crate) fn preview_claude(&self, topic: Option<i64>) -> Result<Option<IdentityPreview<'_>>> {
        if !self.selects_claude(topic) {
            return Ok(None);
        }
        let text = self.read()?;
        Ok(Some(IdentityPreview {
            file: &self.file,
            revision_sha256: format!("{:x}", Sha256::digest(text.as_bytes())),
            position: if self.identity_first(topic) {
                "claude_code.system_prompt.custom.first"
            } else {
                "claude_code.system_prompt.append.first"
            },
            text,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn same_owner_text_is_used_for_selected_topic_and_matrix_only() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("standing.md");
        let mut config = IdentityPromptConfig {
            being_ref: "dm:being:v1:fixture".into(),
            file,
            claude_topics: vec![7],
            claude_all_topics: false,
            claude_identity_first_topics: vec![7],
            claude_matrix: true,
        };
        let body = json!({"beingRef": "dm:being:v1:fixture"});
        let foreign = json!({"beingRef": "dm:being:v1:foreign"});
        std::fs::write(&config.file, "Line one.\nLine two.\n").unwrap();
        for topic in [Some(7), None] {
            let readback = config.preview_claude(topic).unwrap().unwrap();
            assert_eq!(
                config.for_claude(topic, &body).unwrap().unwrap().text,
                readback.text
            );
            assert_eq!(
                config
                    .for_claude(topic, &body)
                    .unwrap()
                    .unwrap()
                    .identity_first,
                topic.is_some()
            );
            assert_eq!(readback.position.ends_with("custom.first"), topic.is_some());
            assert!(config.for_claude(topic, &foreign).is_err());
        }
        assert!(config.for_claude(Some(8), &foreign).unwrap().is_none());
        assert!(config.preview_claude(Some(8)).unwrap().is_none());
        config.claude_all_topics = true;
        config.claude_matrix = false;
        assert!(
            !config
                .for_claude(Some(8), &body)
                .unwrap()
                .unwrap()
                .identity_first
        );
        assert!(config.for_claude(Some(8), &foreign).is_err());
        assert!(config.for_claude(None, &body).unwrap().is_none());

        let prior = config.preview_claude(Some(7)).unwrap().unwrap();
        std::fs::write(&config.file, "Updated line.\n").unwrap();
        let current = config.preview_claude(Some(7)).unwrap().unwrap();
        assert_ne!(prior.revision_sha256, current.revision_sha256);
        assert_eq!(
            config.for_claude(Some(7), &body).unwrap().unwrap().text,
            current.text
        );
    }
}
