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
const MAX_STYLE_BYTES: usize = 2 * 1024;

/// The shared conversation style every daimon receives with its standing
/// identity, at the same rank, unless its owner turns it off or overrides it.
/// Versioned here so every Gateway serves the same revision by default.
pub(crate) const SHARED_CONVERSATION_STYLE: &str =
    include_str!("../identity/conversation-style.md");

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IdentityPromptConfig {
    being_ref: String,
    file: PathBuf,
    #[serde(default)]
    claude_topics: Vec<i64>,
    #[serde(default)]
    claude_all_topics: bool,
    /// Legacy opt-in list from before identity first became the default. It
    /// still selects Claude topics when `identity_first = false`.
    #[serde(default)]
    claude_identity_first_topics: Vec<i64>,
    /// Identity first: the standing identity replaces the harness's own base
    /// prompt, followed by that harness's reviewed operational appendix, for
    /// every selected topic of a harness that can replace its base prompt
    /// (Claude, Codex). `false` keeps the append placement for this
    /// being (rollback switch).
    #[serde(default = "default_identity_first")]
    identity_first: bool,
    /// Per-topic rollback: these Gateway session record IDs keep the append
    /// placement while identity first is on.
    #[serde(default)]
    identity_first_disabled_topics: Vec<i64>,
    /// Gateway session record IDs whose native Codex threads carry the
    /// standing identity (as base instructions when identity first applies,
    /// otherwise at the start of the developer instructions).
    #[serde(default)]
    codex_topics: Vec<i64>,
    #[serde(default)]
    codex_all_topics: bool,
    #[serde(default)]
    claude_matrix: bool,
    /// Gateway session record IDs whose Antigravity (agy ACP) topics carry the
    /// standing identity at agy's system prompt append slot.
    #[serde(default)]
    antigravity_topics: Vec<i64>,
    #[serde(default)]
    antigravity_all_topics: bool,
    /// Gateway session record IDs whose Muse topics carry the standing
    /// identity as Muse's `run.system_prompt_append`.
    #[serde(default)]
    muse_topics: Vec<i64>,
    #[serde(default)]
    muse_all_topics: bool,
    /// The shared conversation style follows the standing identity at the
    /// same rank. `false` turns it off for this being.
    #[serde(default = "default_conversation_style")]
    conversation_style: bool,
    /// Owner override: this file's text replaces the shared style.
    #[serde(default)]
    conversation_style_file: Option<PathBuf>,
}

/// The native harness receiving the standing identity, each at the highest
/// instruction rank its client protocol exposes to Gateway.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdentityHarness {
    Claude,
    Antigravity,
    Muse,
    Codex,
}

/// Identity first is the default; `identity_first = false` rolls it back.
fn default_identity_first() -> bool {
    true
}

/// The shared conversation style is on unless the owner turns it off.
fn default_conversation_style() -> bool {
    true
}

/// Reviewed Codex operational appendices: the installed base instructions
/// minus their role framing, captured per Codex version and model. The first
/// entry also serves a session without an explicit model. Refresh and check
/// them with `scripts/harness_identity_appendix.py`.
const CODEX_APPENDICES: &[(&str, &str)] = &[
    (
        "gpt-6.1-sol",
        include_str!("../adapters/codex/identity-first/codex-0.167.0-gpt-6.1-sol.md"),
    ),
    (
        "gpt-6.2-sol",
        include_str!("../adapters/codex/identity-first/codex-0.167.0-gpt-6.2-sol.md"),
    ),
];

/// Codex base instructions for identity first: the standing identity, then the
/// operational appendix for this model. `None` when no reviewed appendix
/// matches the model; the caller then keeps Codex's own base instructions.
pub(crate) fn codex_base_instructions(identity: &str, model: Option<&str>) -> Option<String> {
    let appendix = match model {
        None => CODEX_APPENDICES.first().map(|(_, text)| *text),
        Some(model) => CODEX_APPENDICES
            .iter()
            .find(|(slug, _)| *slug == model)
            .map(|(_, text)| *text),
    }?;
    Some(format!(
        "{}\n\n{}",
        identity.trim_end(),
        appendix.trim_end()
    ))
}

impl IdentityHarness {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "antigravity" => Some(Self::Antigravity),
            "muse" => Some(Self::Muse),
            "codex" => Some(Self::Codex),
            _ => None,
        }
    }

    /// Whether Gateway replaces the harness's own base prompt. Antigravity's
    /// ACP accepts only `_meta.antigravity.systemPrompt.append`. Muse exposes
    /// `run.system_prompt`, but its replacement and durable readback are not
    /// yet verified against a real provider, so Muse keeps the append rank.
    pub(crate) fn replaces_base_prompt(self) -> bool {
        matches!(self, Self::Claude | Self::Codex)
    }
}

pub(crate) struct StandingIdentity {
    pub text: String,
    pub identity_first: bool,
}

impl StandingIdentity {
    /// Digest a worker must read back from its harness for these exact bytes.
    pub(crate) fn sha256(&self) -> String {
        format!("{:x}", Sha256::digest(self.text.as_bytes()))
    }
}

#[derive(Serialize)]
pub(crate) struct IdentityPreview<'a> {
    file: &'a Path,
    /// Digest of the served text (identity and conversation style), the
    /// value each worker reads back from its harness.
    revision_sha256: String,
    /// Digest of the owner's identity file alone.
    identity_sha256: String,
    conversation_style: StylePreview,
    position: &'static str,
    text: String,
}

#[derive(Serialize)]
pub(crate) struct StylePreview {
    /// "shared", "override" or "off".
    source: &'static str,
    sha256: Option<String>,
}

fn sha256_hex(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// The identity, a blank line, then the conversation style. The identity
/// bytes stay an exact prefix of what is served.
fn compose(identity: &str, style: Option<&str>) -> String {
    match style {
        None => identity.to_owned(),
        Some(style) => {
            let separator = if identity.ends_with('\n') {
                "\n"
            } else {
                "\n\n"
            };
            format!("{identity}{separator}{style}")
        }
    }
}

impl IdentityPromptConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.being_ref.starts_with("dm:being:v1:")
                && self.file.is_absolute()
                && self.claude_topics.iter().all(|id| *id > 0)
                && self.antigravity_topics.iter().all(|id| *id > 0)
                && self.muse_topics.iter().all(|id| *id > 0)
                && self.codex_topics.iter().all(|id| *id > 0)
                && self.identity_first_disabled_topics.iter().all(|id| *id > 0)
                && self
                    .conversation_style_file
                    .as_ref()
                    .is_none_or(|path| path.is_absolute() && self.conversation_style)
                && self.claude_identity_first_topics.iter().all(
                    |id| *id > 0 && (self.claude_all_topics || self.claude_topics.contains(id))
                ),
            "Invalid standing identity selection"
        );
        Ok(())
    }

    fn selects(&self, harness: IdentityHarness, topic: Option<i64>) -> bool {
        let (all, topics, matrix) = match harness {
            IdentityHarness::Claude => (
                self.claude_all_topics,
                &self.claude_topics,
                self.claude_matrix,
            ),
            IdentityHarness::Antigravity => {
                (self.antigravity_all_topics, &self.antigravity_topics, false)
            }
            IdentityHarness::Muse => (self.muse_all_topics, &self.muse_topics, false),
            IdentityHarness::Codex => (self.codex_all_topics, &self.codex_topics, false),
        };
        match topic {
            Some(id) => id > 0 && (all || topics.contains(&id)),
            None => matrix,
        }
    }

    fn read(&self) -> Result<String> {
        let (identity, style) = self.read_parts()?;
        Ok(compose(
            &identity,
            style.as_ref().map(|(_, text)| text.as_str()),
        ))
    }

    /// The owner's identity file and the conversation style with its source.
    fn read_parts(&self) -> Result<(String, Option<(&'static str, String)>)> {
        let identity = read_owner_text(&self.file, MAX_BYTES)?;
        let style = match (&self.conversation_style_file, self.conversation_style) {
            (_, false) => None,
            (Some(path), true) => Some((
                "override",
                read_owner_text(path, MAX_STYLE_BYTES)
                    .context("Invalid conversation style override")?,
            )),
            (None, true) => Some(("shared", SHARED_CONVERSATION_STYLE.to_owned())),
        };
        Ok((identity, style))
    }

    pub(crate) fn for_claude(
        &self,
        topic: Option<i64>,
        body: &Value,
    ) -> Result<Option<StandingIdentity>> {
        self.for_harness(IdentityHarness::Claude, topic, body)
    }

    pub(crate) fn for_harness(
        &self,
        harness: IdentityHarness,
        topic: Option<i64>,
        body: &Value,
    ) -> Result<Option<StandingIdentity>> {
        if !self.selects(harness, topic) {
            return Ok(None);
        }
        ensure!(
            body["beingRef"].as_str() == Some(self.being_ref.as_str()),
            "Standing identity source belongs to a different being"
        );
        Ok(Some(StandingIdentity {
            text: self.read()?,
            identity_first: self.identity_first(harness, topic),
        }))
    }

    /// Codex runs as this Gateway's own native harness, without a signed
    /// worker body to compare; selection is by Gateway session record ID.
    pub(crate) fn for_codex(&self, topic: i64) -> Result<Option<StandingIdentity>> {
        if !self.selects(IdentityHarness::Codex, Some(topic)) {
            return Ok(None);
        }
        Ok(Some(StandingIdentity {
            text: self.read()?,
            identity_first: self.identity_first(IdentityHarness::Codex, Some(topic)),
        }))
    }

    /// Identity first applies to topics (never the Matrix route) of a harness
    /// that can replace its base prompt, unless rolled back for the being or
    /// the topic.
    fn identity_first(&self, harness: IdentityHarness, topic: Option<i64>) -> bool {
        let Some(id) = topic else {
            return false;
        };
        if !harness.replaces_base_prompt() || self.identity_first_disabled_topics.contains(&id) {
            return false;
        }
        self.identity_first
            || (harness == IdentityHarness::Claude
                && self.claude_identity_first_topics.contains(&id))
    }

    #[cfg(test)]
    pub(crate) fn preview_claude(&self, topic: Option<i64>) -> Result<Option<IdentityPreview<'_>>> {
        self.preview(IdentityHarness::Claude, topic)
    }

    pub(crate) fn preview(
        &self,
        harness: IdentityHarness,
        topic: Option<i64>,
    ) -> Result<Option<IdentityPreview<'_>>> {
        if !self.selects(harness, topic) {
            return Ok(None);
        }
        let (identity, style) = self.read_parts()?;
        let text = compose(&identity, style.as_ref().map(|(_, text)| text.as_str()));
        let first = self.identity_first(harness, topic);
        Ok(Some(IdentityPreview {
            file: &self.file,
            revision_sha256: sha256_hex(&text),
            identity_sha256: sha256_hex(&identity),
            conversation_style: match &style {
                None => StylePreview {
                    source: "off",
                    sha256: None,
                },
                Some((source, text)) => StylePreview {
                    source,
                    sha256: Some(sha256_hex(text)),
                },
            },
            position: match harness {
                IdentityHarness::Claude if first => "claude_code.system_prompt.custom.first",
                IdentityHarness::Claude => "claude_code.system_prompt.append.first",
                IdentityHarness::Antigravity => "antigravity.acp._meta.system_prompt.append",
                IdentityHarness::Muse => "muse.run.system_prompt_append",
                IdentityHarness::Codex if first => "codex.base_instructions.first",
                IdentityHarness::Codex => "codex.developer_instructions.first",
            },
            text,
        }))
    }
}

/// An owner-controlled regular file (no symlink, not group/world writable)
/// holding non-empty text of at most `max` bytes.
fn read_owner_text(path: &Path, max: usize) -> Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("Standing identity source unavailable")?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o022 == 0,
        "Standing identity must be an owner-controlled regular file"
    );
    let mut text = String::new();
    file.take((max + 1) as u64).read_to_string(&mut text)?;
    ensure!(
        !text.trim().is_empty() && text.len() <= max && !text.contains('\0'),
        "Invalid standing identity text"
    );
    Ok(text)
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
            identity_first: false,
            identity_first_disabled_topics: vec![],
            codex_topics: vec![],
            codex_all_topics: false,
            claude_matrix: true,
            antigravity_topics: vec![],
            antigravity_all_topics: false,
            muse_topics: vec![],
            muse_all_topics: false,
            conversation_style: false,
            conversation_style_file: None,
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

    #[test]
    fn antigravity_and_muse_topics_use_their_own_selection_and_system_rank() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("standing.md");
        std::fs::write(&file, "Standing identity.\n").unwrap();
        let config: IdentityPromptConfig = toml::from_str(&format!(
            "being_ref = \"dm:being:v1:fixture\"\nfile = {:?}\nantigravity_topics = [11]\nmuse_all_topics = true\n",
            file
        ))
        .unwrap();
        config.validate().unwrap();
        let body = json!({"beingRef": "dm:being:v1:fixture"});
        let foreign = json!({"beingRef": "dm:being:v1:foreign"});
        let agy = config
            .for_harness(IdentityHarness::Antigravity, Some(11), &body)
            .unwrap()
            .unwrap();
        assert!(!agy.identity_first);
        assert_eq!(
            agy.sha256(),
            sha256_hex(&format!(
                "Standing identity.\n\n{SHARED_CONVERSATION_STYLE}"
            ))
        );
        assert!(
            config
                .for_harness(IdentityHarness::Antigravity, Some(12), &body)
                .unwrap()
                .is_none()
        );
        assert!(
            config
                .for_harness(IdentityHarness::Antigravity, None, &body)
                .unwrap()
                .is_none()
        );
        assert!(
            config
                .for_harness(IdentityHarness::Antigravity, Some(11), &foreign)
                .is_err()
        );
        assert!(
            config
                .for_harness(IdentityHarness::Muse, Some(12), &body)
                .unwrap()
                .is_some()
        );
        assert!(
            config
                .for_harness(IdentityHarness::Muse, None, &body)
                .unwrap()
                .is_none()
        );
        assert!(config.for_claude(Some(11), &body).unwrap().is_none());
        let preview = config
            .preview(IdentityHarness::Muse, Some(12))
            .unwrap()
            .unwrap();
        assert_eq!(preview.position, "muse.run.system_prompt_append");
        assert_eq!(preview.revision_sha256, agy.sha256());
        assert_eq!(
            config
                .preview(IdentityHarness::Antigravity, Some(11))
                .unwrap()
                .unwrap()
                .position,
            "antigravity.acp._meta.system_prompt.append"
        );
        assert_eq!(IdentityHarness::parse("muse"), Some(IdentityHarness::Muse));
        assert_eq!(IdentityHarness::parse("qwen"), None);
        let invalid: IdentityPromptConfig = toml::from_str(&format!(
            "being_ref = \"dm:being:v1:fixture\"\nfile = {:?}\nmuse_topics = [0]\n",
            file
        ))
        .unwrap();
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn identity_first_switch_with_being_and_topic_rollback() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("standing.md");
        std::fs::write(&file, "Standing identity.\n").unwrap();
        let load = |extra: &str| -> IdentityPromptConfig {
            let config: IdentityPromptConfig = toml::from_str(&format!(
                "being_ref = \"dm:being:v1:fixture\"\nfile = {:?}\nclaude_all_topics = true\nclaude_matrix = true\nmuse_all_topics = true\nantigravity_all_topics = true\ncodex_topics = [5, 6]\n{extra}",
                file
            ))
            .unwrap();
            config.validate().unwrap();
            config
        };
        let body = json!({"beingRef": "dm:being:v1:fixture"});
        let first = |config: &IdentityPromptConfig, harness, topic| {
            config
                .for_harness(harness, topic, &body)
                .unwrap()
                .unwrap()
                .identity_first
        };
        let on = load("");
        assert!(first(&on, IdentityHarness::Claude, Some(5)));
        assert!(!first(&on, IdentityHarness::Muse, Some(5)));
        assert!(!first(&on, IdentityHarness::Antigravity, Some(5)));
        assert!(!first(&on, IdentityHarness::Claude, None));
        assert!(on.for_codex(5).unwrap().unwrap().identity_first);
        assert!(on.for_codex(7).unwrap().is_none());
        assert_eq!(
            on.preview(IdentityHarness::Codex, Some(6))
                .unwrap()
                .unwrap()
                .position,
            "codex.base_instructions.first"
        );

        let topic_off = load("identity_first = true\nidentity_first_disabled_topics = [5]\n");
        assert!(!first(&topic_off, IdentityHarness::Claude, Some(5)));
        assert!(!first(&topic_off, IdentityHarness::Muse, Some(5)));
        assert!(!topic_off.for_codex(5).unwrap().unwrap().identity_first);
        assert!(topic_off.for_codex(6).unwrap().unwrap().identity_first);

        let being_off = load("identity_first = false\nclaude_identity_first_topics = [6]\n");
        assert!(!first(&being_off, IdentityHarness::Claude, Some(5)));
        assert!(first(&being_off, IdentityHarness::Claude, Some(6)));
        assert!(!first(&being_off, IdentityHarness::Muse, Some(6)));
        assert!(!being_off.for_codex(6).unwrap().unwrap().identity_first);
        assert_eq!(
            being_off
                .preview(IdentityHarness::Codex, Some(6))
                .unwrap()
                .unwrap()
                .position,
            "codex.developer_instructions.first"
        );
    }

    #[test]
    fn codex_base_instructions_need_a_reviewed_appendix_for_the_model() {
        let identity = "Identity.\n";
        let default = codex_base_instructions(identity, None).unwrap();
        assert!(default.starts_with("Identity.\n\n"));
        assert!(default.len() > identity.len() + 2);
        for (model, appendix) in CODEX_APPENDICES {
            let composed = codex_base_instructions(identity, Some(model)).unwrap();
            assert!(composed.ends_with(appendix.trim_end()));
        }
        assert!(codex_base_instructions(identity, Some("unreviewed-model")).is_none());
    }
    #[test]
    fn shared_conversation_style_follows_the_identity_unless_off_or_overridden() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("standing.md");
        let style = dir.path().join("style.md");
        std::fs::write(&file, "Standing identity.").unwrap();
        std::fs::write(&style, "Own style.\n").unwrap();
        let load = |extra: &str| -> IdentityPromptConfig {
            toml::from_str(&format!(
                "being_ref = \"dm:being:v1:fixture\"\nfile = {:?}\nclaude_all_topics = true\ncodex_all_topics = true\nmuse_all_topics = true\nantigravity_all_topics = true\n{extra}",
                file
            ))
            .unwrap()
        };
        let body = json!({"beingRef": "dm:being:v1:fixture"});
        let shared = load("");
        shared.validate().unwrap();
        let expected = format!("Standing identity.\n\n{SHARED_CONVERSATION_STYLE}");
        for harness in [
            IdentityHarness::Claude,
            IdentityHarness::Antigravity,
            IdentityHarness::Muse,
            IdentityHarness::Codex,
        ] {
            let served = shared
                .for_harness(harness, Some(3), &body)
                .unwrap()
                .unwrap();
            assert_eq!(served.text, expected);
            let preview = shared.preview(harness, Some(3)).unwrap().unwrap();
            assert_eq!(preview.text, expected);
            assert_eq!(preview.revision_sha256, served.sha256());
            assert_eq!(preview.identity_sha256, sha256_hex("Standing identity."));
            assert_eq!(preview.conversation_style.source, "shared");
            assert_eq!(
                preview.conversation_style.sha256,
                Some(sha256_hex(SHARED_CONVERSATION_STYLE))
            );
        }
        assert_eq!(shared.for_codex(3).unwrap().unwrap().text, expected);

        let off = load("conversation_style = false\n");
        off.validate().unwrap();
        assert_eq!(
            off.for_codex(3).unwrap().unwrap().text,
            "Standing identity."
        );
        let preview = off
            .preview(IdentityHarness::Claude, Some(3))
            .unwrap()
            .unwrap();
        assert_eq!(preview.conversation_style.source, "off");
        assert_eq!(preview.conversation_style.sha256, None);
        assert_eq!(preview.revision_sha256, preview.identity_sha256);

        let own = load(&format!("conversation_style_file = {:?}\n", style));
        own.validate().unwrap();
        assert_eq!(
            own.for_codex(3).unwrap().unwrap().text,
            "Standing identity.\n\nOwn style.\n"
        );
        assert_eq!(
            own.preview(IdentityHarness::Muse, Some(3))
                .unwrap()
                .unwrap()
                .conversation_style
                .source,
            "override"
        );
        std::fs::write(&style, "x".repeat(MAX_STYLE_BYTES + 1)).unwrap();
        assert!(own.for_codex(3).is_err());

        assert!(
            load("conversation_style_file = \"relative.md\"\n")
                .validate()
                .is_err()
        );
        assert!(
            load(&format!(
                "conversation_style = false\nconversation_style_file = {:?}\n",
                style
            ))
            .validate()
            .is_err()
        );
    }

    #[test]
    fn shared_conversation_style_is_short_and_being_neutral() {
        let style = SHARED_CONVERSATION_STYLE;
        assert!(style.ends_with('\n') && style.len() <= MAX_STYLE_BYTES);
        assert!(style.lines().count() <= 12);
        assert!(!style.contains("CompAII"));
    }
}
