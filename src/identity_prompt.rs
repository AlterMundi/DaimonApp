//! Owner-selected standing identity, independent of native session history.
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    os::unix::{fs::MetadataExt, fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Our own defensive limit on the owner's identity file, not a provider limit
/// (#1602: 8 KiB silently stopped every daimon when the identity grew).
pub(crate) const MAX_BYTES: usize = 16 * 1024;
/// Suffix of the last identity revision that passed validation, kept beside
/// the owner's file and served while the file itself is invalid.
const LAST_VALID_SUFFIX: &str = ".last-valid";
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
    /// Shared by every clone of this configuration in one Gateway process.
    #[serde(skip)]
    health: Arc<IdentityHealth>,
}

/// Why the owner's identity file is not served right now, and what is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct IdentityFault {
    /// The validation failure, in plain words.
    pub reason: String,
    /// Digest of the invalid bytes (bounded read), or of the failure when
    /// the file cannot be read; one incident per distinct invalid revision.
    pub candidate: String,
    /// Digest of the last valid identity served in its place, if any.
    pub last_valid_sha256: Option<String>,
}

impl IdentityFault {
    /// Stable incident name for this invalid revision.
    pub(crate) fn incident(&self) -> String {
        format!("standing-identity-{}", &self.candidate[..16])
    }
}

#[derive(Debug, Default)]
struct IdentityHealth {
    fault: Mutex<Option<IdentityFault>>,
    changed: tokio::sync::Notify,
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
    /// "file", or "last_valid" while the owner's file is invalid.
    served_from: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    fault: Option<IdentityFault>,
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
        let (identity, style, _) = self.read_parts(true)?;
        Ok(compose(
            &identity,
            style.as_ref().map(|(_, text)| text.as_str()),
        ))
    }

    /// The last valid revision kept beside the owner's file.
    fn last_valid_path(&self) -> PathBuf {
        let mut name = self.file.file_name().unwrap_or_default().to_os_string();
        name.push(LAST_VALID_SUFFIX);
        self.file.with_file_name(name)
    }

    /// The identity to serve: the owner's file when it is valid, otherwise
    /// the last valid revision, with the fault that made it necessary. A
    /// serving read (`record`) keeps the last valid revision current and
    /// records the fault for the alert; a preview changes nothing.
    fn identity_text(&self, record: bool) -> Result<(String, Option<IdentityFault>)> {
        match read_owner_text(&self.file, MAX_BYTES) {
            Ok(text) => {
                if record {
                    if let Err(error) = keep_last_valid(&self.last_valid_path(), &text) {
                        tracing::warn!("Last valid standing identity not kept: {error:#}");
                    }
                    self.set_fault(None);
                }
                Ok((text, None))
            }
            Err(error) => {
                let fallback = read_owner_text(&self.last_valid_path(), MAX_BYTES).ok();
                let fault = IdentityFault {
                    reason: format!("{error:#}"),
                    candidate: candidate_digest(&self.file, &error),
                    last_valid_sha256: fallback.as_deref().map(sha256_hex),
                };
                if record {
                    tracing::error!(
                        reason = %fault.reason,
                        fallback = fault.last_valid_sha256.is_some(),
                        "Standing identity file is invalid"
                    );
                    self.set_fault(Some(fault.clone()));
                }
                match fallback {
                    Some(text) => Ok((text, Some(fault))),
                    None => Err(error),
                }
            }
        }
    }

    fn set_fault(&self, fault: Option<IdentityFault>) {
        let mut current = self.health.fault.lock().expect("identity health poisoned");
        if *current != fault {
            *current = fault;
            self.health.changed.notify_one();
        }
    }

    /// Read the owner's file as a turn would, so a bad edit is found and the
    /// last valid revision kept even while no turn runs. Returns the fault.
    pub(crate) fn probe(&self) -> Option<IdentityFault> {
        let _ = self.identity_text(true);
        self.fault()
    }

    /// The current fault, as last observed by a serving read or probe.
    pub(crate) fn fault(&self) -> Option<IdentityFault> {
        self.health
            .fault
            .lock()
            .expect("identity health poisoned")
            .clone()
    }

    /// Resolves when a serving read finds the identity fault changed.
    pub(crate) async fn fault_changed(&self) {
        self.health.changed.notified().await;
    }

    /// The owner's identity file and the conversation style with its source.
    #[allow(clippy::type_complexity)]
    fn read_parts(
        &self,
        record: bool,
    ) -> Result<(
        String,
        Option<(&'static str, String)>,
        Option<IdentityFault>,
    )> {
        let (identity, fault) = self.identity_text(record)?;
        Ok((identity, self.style()?, fault))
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
        let (identity, style, fault) = self.read_parts(false)?;
        let text = compose(&identity, style.as_ref().map(|(_, text)| text.as_str()));
        let first = self.identity_first(harness, topic);
        Ok(Some(IdentityPreview {
            file: &self.file,
            served_from: if fault.is_some() {
                "last_valid"
            } else {
                "file"
            },
            fault,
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
    let mut bytes = Vec::new();
    file.take((max + 1) as u64).read_to_end(&mut bytes)?;
    check_text(bytes, max, metadata.len())
}

/// The same text rules for a served file and a candidate, with the reason
/// in plain words: valid UTF-8, no NUL, not blank, at most `max` bytes.
fn check_text(bytes: Vec<u8>, max: usize, len: u64) -> Result<String> {
    ensure!(
        bytes.len() <= max,
        "Invalid standing identity text: {len} bytes, over the {max}-byte limit"
    );
    let text = String::from_utf8(bytes)
        .map_err(|_| anyhow::anyhow!("Invalid standing identity text: not UTF-8"))?;
    ensure!(
        !text.contains('\0'),
        "Invalid standing identity text: contains a NUL byte"
    );
    ensure!(
        !text.trim().is_empty(),
        "Invalid standing identity text: empty"
    );
    Ok(text)
}

/// Digest naming an invalid revision: its first bytes when readable,
/// otherwise the failure itself.
fn candidate_digest(path: &Path, error: &anyhow::Error) -> String {
    let bytes = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .and_then(|file| {
            let mut bytes = Vec::new();
            file.take(4 * MAX_BYTES as u64).read_to_end(&mut bytes)?;
            Ok(bytes)
        });
    match bytes {
        Ok(bytes) => format!("{:x}", Sha256::digest(&bytes)),
        Err(_) => sha256_hex(&format!("{error:#}")),
    }
}

/// Replace `path` with `text` atomically, owner-only (0600), synced.
fn write_atomic(path: &Path, text: &str) -> Result<()> {
    let dir = path
        .parent()
        .context("Standing identity path has no folder")?;
    let name = path
        .file_name()
        .context("Standing identity path has no name")?;
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".tmp-{}", std::process::id()));
    let tmp = dir.join(tmp_name);
    let result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)?;
        std::fs::File::open(dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.with_context(|| format!("Could not write {}", path.display()))
}

/// Keep `text` (already validated) as the last valid revision, unless it is
/// already that revision.
fn keep_last_valid(path: &Path, text: &str) -> Result<()> {
    if read_owner_text(path, MAX_BYTES).is_ok_and(|kept| kept == text) {
        return Ok(());
    }
    write_atomic(path, text)
}

impl IdentityPromptConfig {
    /// Validate a candidate identity (and the conversation style it will be
    /// served with) without writing anything.
    pub(crate) fn check_candidate(&self, candidate: &Path) -> Result<Value> {
        let text = read_candidate(candidate)?;
        let style = self.style()?;
        let served = compose(&text, style.as_ref().map(|(_, text)| text.as_str()));
        Ok(serde_json::json!({
            "file": self.file,
            "bytes": text.len(),
            "max_bytes": MAX_BYTES,
            "identity_sha256": sha256_hex(&text),
            "revision_sha256": sha256_hex(&served),
        }))
    }

    /// The only writer the owner needs: validate the candidate, keep the
    /// current valid revision as the last valid one, replace the file
    /// atomically, then read it back exactly as a turn would. A failure at
    /// any step leaves a valid identity in place.
    pub(crate) fn write_checked(&self, candidate: &Path) -> Result<Value> {
        let mut report = self.check_candidate(candidate)?;
        let text = read_candidate(candidate)?;
        let previous = read_owner_text(&self.file, MAX_BYTES).ok();
        if let Some(previous) = &previous {
            keep_last_valid(&self.last_valid_path(), previous)?;
        }
        write_atomic(&self.file, &text)?;
        match read_owner_text(&self.file, MAX_BYTES) {
            Ok(served) if served == text => {}
            readback => {
                if let Some(previous) = &previous {
                    write_atomic(&self.file, previous)?;
                }
                anyhow::bail!(
                    "Standing identity readback failed after writing; previous revision restored: {}",
                    readback
                        .err()
                        .map(|e| format!("{e:#}"))
                        .unwrap_or_else(|| "content differs".into())
                );
            }
        }
        keep_last_valid(&self.last_valid_path(), &text)?;
        report["previous_sha256"] = serde_json::json!(previous.as_deref().map(sha256_hex));
        report["written"] = serde_json::json!(true);
        Ok(report)
    }

    fn style(&self) -> Result<Option<(&'static str, String)>> {
        Ok(
            match (&self.conversation_style_file, self.conversation_style) {
                (_, false) => None,
                (Some(path), true) => Some((
                    "override",
                    read_owner_text(path, MAX_STYLE_BYTES)
                        .context("Invalid conversation style override")?,
                )),
                (None, true) => Some(("shared", SHARED_CONVERSATION_STYLE.to_owned())),
            },
        )
    }
}

/// A candidate may live anywhere the owner can read; it is never followed
/// through a link and must pass the served-text rules.
fn read_candidate(path: &Path) -> Result<String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("Candidate identity unavailable: {}", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file(),
        "Candidate identity must be a regular file"
    );
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    check_text(bytes, MAX_BYTES, metadata.len())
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
            health: Default::default(),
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
    fn invalid_identity_serves_the_last_valid_revision_and_reports_the_fault() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("STANDING-IDENTITY.md");
        let config: IdentityPromptConfig = toml::from_str(&format!(
            "being_ref = \"dm:being:v1:fixture\"\nfile = {:?}\nclaude_all_topics = true\nconversation_style = false\n",
            file
        ))
        .unwrap();
        let body = json!({"beingRef": "dm:being:v1:fixture"});
        // No valid revision ever seen: refused as before, but recorded.
        std::fs::write(&file, "x".repeat(MAX_BYTES + 1)).unwrap();
        assert!(config.for_claude(Some(1), &body).is_err());
        let fault = config.fault().unwrap();
        assert!(
            fault.reason.contains("over the 16384-byte limit"),
            "{}",
            fault.reason
        );
        assert!(fault.last_valid_sha256.is_none());

        // 16 KiB is accepted, and becomes the last valid revision.
        let valid = "y".repeat(MAX_BYTES);
        std::fs::write(&file, &valid).unwrap();
        assert_eq!(
            config.for_claude(Some(1), &body).unwrap().unwrap().text,
            valid
        );
        assert!(config.fault().is_none());
        let kept = dir.path().join("STANDING-IDENTITY.md.last-valid");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), valid);
        assert_eq!(std::fs::metadata(&kept).unwrap().mode() & 0o777, 0o600);

        // A bad edit: turns keep the last valid revision, the fault is loud.
        std::fs::write(&file, "z".repeat(MAX_BYTES + 400)).unwrap();
        assert_eq!(
            config.for_claude(Some(1), &body).unwrap().unwrap().text,
            valid
        );
        let fault = config.probe().unwrap();
        assert_eq!(fault.last_valid_sha256, Some(sha256_hex(&valid)));
        let preview = config.preview_claude(Some(1)).unwrap().unwrap();
        assert_eq!(preview.served_from, "last_valid");
        assert_eq!(preview.text, valid);
        // A preview never replaces the kept revision.
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), valid);
        std::fs::write(&file, "\n \n").unwrap();
        assert!(config.probe().unwrap().reason.contains("empty"));

        // Fixed: served as written, fault cleared.
        std::fs::write(&file, "Fixed.\n").unwrap();
        assert!(config.probe().is_none());
        assert_eq!(
            config.preview_claude(Some(1)).unwrap().unwrap().served_from,
            "file"
        );
    }

    #[test]
    fn identity_writer_refuses_invalid_text_and_keeps_the_previous_revision() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("STANDING-IDENTITY.md");
        std::fs::write(&file, "Previous.\n").unwrap();
        let config: IdentityPromptConfig = toml::from_str(&format!(
            "being_ref = \"dm:being:v1:fixture\"\nfile = {:?}\nclaude_all_topics = true\n",
            file
        ))
        .unwrap();
        let candidate = dir.path().join("candidate.md");
        for bad in ["x".repeat(MAX_BYTES + 1), "  \n".into(), "a\0b".into()] {
            std::fs::write(&candidate, &bad).unwrap();
            assert!(config.check_candidate(&candidate).is_err());
            assert!(config.write_checked(&candidate).is_err());
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "Previous.\n");
        }
        std::fs::write(&candidate, [0xff, 0xfe]).unwrap();
        assert!(config.write_checked(&candidate).is_err());
        let link = dir.path().join("link.md");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(config.check_candidate(&link).is_err());

        let next = format!("{}\n", "n".repeat(MAX_BYTES - 1));
        std::fs::write(&candidate, &next).unwrap();
        let checked = config.check_candidate(&candidate).unwrap();
        assert_eq!(checked["bytes"], MAX_BYTES);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "Previous.\n");
        let report = config.write_checked(&candidate).unwrap();
        assert_eq!(report["written"], true);
        assert_eq!(report["previous_sha256"], sha256_hex("Previous.\n"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), next);
        assert_eq!(std::fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("STANDING-IDENTITY.md.last-valid")).unwrap(),
            next
        );
        assert_eq!(
            config
                .preview_claude(Some(1))
                .unwrap()
                .unwrap()
                .revision_sha256,
            checked["revision_sha256"]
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
