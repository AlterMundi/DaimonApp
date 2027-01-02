//! Human interaction contracts shared by the text controller and later adapters.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::models::SessionKey;

pub(crate) mod arbiter;
pub(crate) mod delivery_failure;
pub(crate) mod session_hold;

/// Topics whose verified Claude quota cut Gateway continues by itself.
/// The configuration accepts the string "all" (every Claude-routed work
/// topic) or a list of topic IDs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClaudeQuotaResumeTopics {
    pub all: bool,
    pub topics: Vec<i64>,
}

impl<'de> Deserialize<'de> for ClaudeQuotaResumeTopics {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Selection {
            Word(String),
            List(Vec<i64>),
        }
        match Selection::deserialize(deserializer)? {
            Selection::Word(word) if word == "all" => Ok(Self {
                all: true,
                topics: Vec::new(),
            }),
            Selection::Word(_) => Err(serde::de::Error::custom(
                "quota resume topics are \"all\" or a list of topic IDs",
            )),
            Selection::List(topics) => Ok(Self { all: false, topics }),
        }
    }
}

/// A paired human original is the signal: Gateway retains it, restores its
/// receiver and delivers it without the human resending anything. See
/// docs/human-original-delivery.md.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OriginalDeliveryConfig {
    #[serde(default = "original_delivery_enabled")]
    pub enabled: bool,
    /// The paired human's name in the late packet header.
    #[serde(default)]
    pub human_name: Option<String>,
}

fn original_delivery_enabled() -> bool {
    true
}

impl Default for OriginalDeliveryConfig {
    fn default() -> Self {
        Self {
            enabled: original_delivery_enabled(),
            human_name: None,
        }
    }
}

/// `[interaction.supervision]`: see `app/supervision.rs`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SupervisionConfig {
    /// The file that a program outside this one watches. Absent writes none.
    pub projection: Option<std::path::PathBuf>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InteractionConfig {
    pub human_id: i64,
    pub chat_id: i64,
    pub topic_id: i64,
    /// Secondary work-topic presentation, never routing ingress.
    #[serde(default)]
    pub telegram_projection: bool,
    /// Optional copies in the integrating entry, independent of work-topic copies.
    #[serde(default)]
    pub telegram_entry_projection: bool,
    /// Experimental finite workflow context returns; default off until qualified.
    #[serde(default)]
    pub native_workflow_returns: bool,
    /// Bounded canonical routed result/question returns, disabled until qualified.
    #[serde(default)]
    pub native_routed_returns: bool,
    #[serde(default)]
    pub supervision: SupervisionConfig,
    pub artifact_store: Option<ArtifactConfig>,
    /// One explicitly configured private projection; no model-selected command.
    pub private_projection: Option<PrivateProjectionConfig>,
    /// Separate fixed Alerts repair purpose; absent selects no repair action.
    pub alerts_repair: Option<PrivateProjectionConfig>,
    #[serde(default)]
    pub targets: Vec<Target>,
    /// Include existing bound conversations owned by this human in this chat.
    #[serde(default)]
    pub discover_owned_sessions: bool,
    /// Owner-selected parent for individually allocated independent topics.
    pub topic_workspace_root: Option<std::path::PathBuf>,
    /// Explicit inert per-being vocabulary; omitted keeps the legacy portrait.
    pub expression_pack: Option<crate::ascii::ExpressionPack>,
    /// Retired static Matrix destination list. Still accepted so existing
    /// configurations load, but ignored: destinations are the being's live
    /// signed tribe membership, read from `matrix_transport` at send time.
    #[serde(default)]
    pub matrix_targets: Option<serde::de::IgnoredAny>,
    pub matrix_transport: Option<MatrixTransportConfig>,
    pub claude_foreground: Option<ForegroundConfig>,
    /// Direct owned topics eligible for one continuation from a verified
    /// no-work quota cut: a list of topic IDs, or "all" for every
    /// Claude-routed work topic. The integrating entry is never included.
    #[serde(default)]
    pub claude_quota_resume_topics: ClaudeQuotaResumeTopics,
    /// Direct owned Muse topics eligible for one continuation after a
    /// verified subscription quota refusal before any native work: a list of
    /// topic IDs, or "all" for every Muse-routed work topic. The integrating
    /// entry is never included.
    #[serde(default)]
    pub muse_quota_resume_topics: ClaudeQuotaResumeTopics,
    /// Direct owned Antigravity (agy CLI) topics eligible for one
    /// continuation after a verified quota refusal before any native work: a
    /// list of topic IDs, or "all" for every agy-routed work topic. The
    /// integrating entry is never included.
    #[serde(default)]
    pub antigravity_quota_resume_topics: ClaudeQuotaResumeTopics,
    /// Gateway's own delivery of retained paired human originals.
    #[serde(default)]
    pub original_delivery: OriginalDeliveryConfig,
    pub goose_foreground: Option<ForegroundConfig>,
    pub muse_foreground: Option<ForegroundConfig>,
    pub qwen_foreground: Option<ForegroundConfig>,
    pub minimax_foreground: Option<ForegroundConfig>,
    pub antigravity_foreground: Option<ForegroundConfig>,
    /// Existing SDK worker for signed Matrix originals when a topic uses agy.
    pub antigravity_matrix_foreground: Option<ForegroundConfig>,
    /// Owner-only durable visibility publication; never a model signing API.
    pub matrix_publication: Option<crate::store::PublicationConfig>,
    /// The `publication_socket` of the entry of the new core that serves the
    /// integrating entry: while the new core owns it, that entry publishes.
    pub matrix_publication_socket: Option<std::path::PathBuf>,
    /// One owner-selected incoming channel; no automatic reader is enabled.
    pub matrix_inbox_channel: Option<String>,
    /// Model-free mailbox reading and distribution, at most once per minute.
    /// Omitted means on whenever an owner-selected inbox is configured, as the
    /// messaging plan requires; `false` keeps the previous heartbeat-only read.
    #[serde(default)]
    pub matrix_mailbox_observation: Option<bool>,
    /// Consult-only arbiter topics with Gateway-enforced per-topic limits.
    #[serde(default)]
    pub arbiter_topics: Vec<arbiter::ArbiterTopic>,
    /// The harness that serves the general conversation (the entry). Omitted
    /// keeps Codex. `claude` serves it through `claude_foreground`; the
    /// retained Codex thread stays the entry's binding anchor and rollback.
    #[serde(default)]
    pub(crate) general_harness: Option<crate::execution::Harness>,
    /// The harness of every topic Gateway first sees after this selection,
    /// however it was created (a Telegram forum topic, `/topic`, a controller
    /// creation). Omitted or `codex` keeps Codex. `claude` requires an
    /// interaction-direct `claude_foreground`. The choice is recorded per topic
    /// when its session starts; explicit targets and creation profiles win.
    #[serde(default)]
    pub(crate) new_topic_harness: Option<crate::execution::Harness>,
    /// Seconds of quiet after the latest exchange before the Activity
    /// observer's automatic Telegram card appears, for every harness.
    /// Omitted means ten seconds; see docs/activity-indicator.md.
    #[serde(default)]
    pub idle_status_card_seconds: Option<u64>,
}

/// The accepted range of `idle_status_card_seconds`.
pub const IDLE_STATUS_CARD_SECONDS: std::ops::RangeInclusive<u64> = 5..=300;

/// Fixed host purposes retain independent bounded receipts, not actor-selected commands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OwnerActionPurpose {
    Projection,
    AlertsRepair,
}

#[cfg(target_os = "linux")]
impl OwnerActionPurpose {
    pub(crate) fn journal_name(self) -> &'static str {
        match self {
            Self::Projection => "private_projection",
            Self::AlertsRepair => "alerts_repair",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateProjectionConfig {
    pub task_id: String,
    pub command: Vec<String>,
    pub working_directory: std::path::PathBuf,
    pub snapshot: std::path::PathBuf,
    pub reconciliation: std::path::PathBuf,
    pub reconciliation_return_pointer: String,
    pub reconciliation_partial_pointer: String,
    pub timeout_seconds: u64,
}

impl PrivateProjectionConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            !self.task_id.is_empty()
                && self.task_id.len() <= 128
                && self
                    .task_id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
                && !self.command.is_empty()
                && self.command.len() <= 32
                && std::path::Path::new(&self.command[0]).is_absolute()
                && self
                    .command
                    .iter()
                    .all(|s| !s.is_empty() && s.len() <= 4096 && !s.contains('\0'))
                && self.working_directory.is_absolute()
                && self.snapshot.is_absolute()
                && self.reconciliation.is_absolute()
                && self.reconciliation_return_pointer.starts_with('/')
                && self.reconciliation_return_pointer.len() <= 256
                && self.reconciliation_partial_pointer.starts_with('/')
                && self.reconciliation_partial_pointer.len() <= 256
                && (1..=20).contains(&self.timeout_seconds),
            "Invalid fixed private projection action"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactConfig {
    pub directory: std::path::PathBuf,
    #[serde(default = "artifact_hours")]
    pub retention_hours: u64,
    #[serde(default = "artifact_file_limit")]
    pub max_file_bytes: u64,
    #[serde(default = "artifact_total_limit")]
    pub max_total_bytes: u64,
}
fn artifact_hours() -> u64 {
    24
}
fn artifact_file_limit() -> u64 {
    64 * 1024 * 1024
}
fn artifact_total_limit() -> u64 {
    512 * 1024 * 1024
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub name: String,
    pub topic_id: i64,
    pub(crate) harness: Option<crate::execution::Harness>,
}

/// Select the matching configuration of an installed owner worker.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EmptyTopicProfile {
    pub harness: crate::execution::Harness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// Explicit owner setup for technical sends; never a model-selected command.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatrixTransportConfig {
    pub command: Vec<String>,
    pub source: MatrixDestination,
    pub timeout_seconds: u64,
    /// Private operator-selected accounting binding; absent keeps ordinary fuel.
    pub native_funding_binding: Option<std::path::PathBuf>,
    /// Additional native ceilings, selected only by this private host config.
    pub native_host_restrictions: Option<NativeHostRestrictions>,
    /// Root attention only; delegated work keeps the global/default selection.
    #[serde(default)]
    pub native_attention_host_restrictions:
        std::collections::BTreeMap<crate::store::HeartbeatLane, NativeHostRestrictions>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForegroundConfig {
    pub transport: MatrixTransportConfig,
    pub worker_command: Vec<String>,
    #[serde(default)]
    pub interaction_direct: bool,
    /// Use the signed-in agy CLI worker for the selected Antigravity topic.
    #[serde(default)]
    pub agy_cli: bool,
    /// Stable identity stored alongside the selected Goose topic's ACP sessions.
    pub goose_topic_store_id: Option<String>,
    /// Owner-fixed sending body and command for explicitly selected Interaction text.
    pub interaction_origin: Option<MatrixTransportConfig>,
    /// `/we` (Claude, Goose, Antigravity): the conversation of the new core
    /// that is this body, as `CHAT:THREAD`. A signed request to the body is
    /// run by it as a commission of the sender, and its answer goes back
    /// signed. None: the Gateway's worker runs it, while that engine is on.
    pub new_core_conversation: Option<String>,
}

impl ForegroundConfig {
    /// The conversation of the new core that is this body.
    pub(crate) fn new_core_key(&self) -> Option<SessionKey> {
        let (chat, thread) = self.new_core_conversation.as_deref()?.split_once(':')?;
        Some(SessionKey::new(
            chat.parse().ok()?,
            Some(thread.parse().ok()?),
        ))
    }

    pub(crate) fn supports_attributed_handoffs(&self, engine: ForegroundEngine) -> bool {
        engine.attributed_handoff_text_limit(self.agy_cli).is_some()
            && (engine != ForegroundEngine::Goose
                || (cfg!(target_os = "linux") && self.goose_topic_store_id.is_some()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ForegroundEngine {
    Claude,
    Goose,
    Muse,
    Qwen,
    MiniMax,
    Antigravity,
}

/// Receiver selection for a retained original. The boolean enables ACP images
/// for a topic explicitly using agy.
pub(crate) type ForegroundAdmission<'a> = (ForegroundEngine, &'a MatrixDestination, bool);

impl ForegroundEngine {
    pub(crate) const fn for_harness(harness: crate::execution::Harness) -> Option<Self> {
        use crate::execution::Harness;
        match harness {
            Harness::Codex => None,
            Harness::Claude => Some(Self::Claude),
            Harness::Goose => Some(Self::Goose),
            Harness::Muse => Some(Self::Muse),
            Harness::Qwen => Some(Self::Qwen),
            Harness::MiniMax => Some(Self::MiniMax),
            Harness::Antigravity => Some(Self::Antigravity),
        }
    }

    pub(crate) const fn harness(self) -> crate::execution::Harness {
        use crate::execution::Harness;
        match self {
            Self::Claude => Harness::Claude,
            Self::Goose => Harness::Goose,
            Self::Muse => Harness::Muse,
            Self::Qwen => Harness::Qwen,
            Self::MiniMax => Harness::MiniMax,
            Self::Antigravity => Harness::Antigravity,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        self.harness().name()
    }

    pub(crate) const fn attributed_handoff_text_limit(self, agy_cli: bool) -> Option<usize> {
        match self {
            Self::Claude => Some(8192),
            Self::Antigravity if agy_cli => Some(8192),
            Self::Muse | Self::Goose | Self::Qwen | Self::MiniMax => Some(8192),
            Self::Antigravity => None,
        }
    }
}

fn valid_owner_command(command: &[String]) -> bool {
    !command.is_empty()
        && command.len() <= 32
        && std::path::Path::new(&command[0]).is_absolute()
        && !command
            .iter()
            .any(|arg| arg.is_empty() || arg.len() > 4096 || arg.contains('\0'))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeHostRestrictions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_limits: Option<NativeProcessLimits>,
    pub permissions: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub suppress_hooks: bool,
    pub tools: Vec<NativeHostTool>,
    pub environment: std::collections::HashMap<String, String>,
    pub code_mode_limits: NativeCodeModeLimits,
}

impl std::fmt::Debug for NativeHostRestrictions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeHostRestrictions")
            .field("tools", &self.tools.len())
            .field("environment_values", &self.environment.len())
            .field("code_mode_limits", &self.code_mode_limits)
            .field("process_limits", &self.process_limits)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeHostTool {
    pub name: String,
    pub namespace: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeCodeModeLimits {
    pub max_heap_size_bytes: u64,
    pub max_yield_time_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeProcessLimits {
    pub memory_bytes: u64,
    pub cpu_percent: u32,
    pub tasks: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable_storage: Option<NativeWritableStorageLimits>,
}

/// Existing operator storage; never allocation authority or a filesystem grant.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeWritableStorageLimits {
    pub root: std::path::PathBuf,
    pub max_bytes: u64,
}

impl std::fmt::Debug for NativeWritableStorageLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeWritableStorageLimits")
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

impl NativeHostRestrictions {
    pub(crate) fn validate(&self) -> Result<()> {
        let name = |value: &str| {
            !value.is_empty() && value.len() <= 200 && !value.chars().any(char::is_control)
        };
        anyhow::ensure!(
            self.process_limits
                .as_ref()
                .is_none_or(
                    |limits| (1..=1024 * 1024 * 1024).contains(&limits.memory_bytes)
                        && (1..=100).contains(&limits.cpu_percent)
                        && (1..=128).contains(&limits.tasks)
                        && limits.writable_storage.as_ref().is_none_or(|storage| {
                            storage.root.is_absolute()
                                && storage.root.parent().is_some()
                                && (1..=16 * 1024 * 1024 * 1024).contains(&storage.max_bytes)
                        })
                )
                && name(&self.permissions)
                && self.tools.len() <= 256
                && self.tools.iter().all(|tool| name(&tool.name)
                    && tool
                        .namespace
                        .as_ref()
                        .is_none_or(|ns| ns.len() <= 200 && !ns.chars().any(char::is_control)))
                && self.environment.len() <= 256
                && self.environment.iter().all(|(key, value)| !key.is_empty()
                    && !key.contains(['\0', '='])
                    && !value.contains('\0'))
                && self.environment.iter().fold(0usize, |n, (k, v)| n
                    .saturating_add(k.len())
                    .saturating_add(v.len()))
                    <= 64 * 1024
                && self.code_mode_limits.max_heap_size_bytes > 0
                && usize::try_from(self.code_mode_limits.max_heap_size_bytes).is_ok()
                && self.code_mode_limits.max_yield_time_ms > 0,
            "Invalid bounded native host restrictions"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MatrixDestination {
    Being {
        being_ref: String,
    },
    Body {
        being_ref: String,
        embodiment_id: String,
    },
}
impl MatrixDestination {
    pub fn being(&self) -> &str {
        match self {
            Self::Being { being_ref } | Self::Body { being_ref, .. } => being_ref,
        }
    }
    pub fn validate(&self) -> Result<()> {
        let suffix = self.being().strip_prefix("dm:being:v1:").unwrap_or("");
        if suffix.len() != 43
            || !suffix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            bail!("Explicit signed Matrix being reference required");
        }
        if let Self::Body { embodiment_id, .. } = self
            && (embodiment_id.is_empty()
                || embodiment_id.len() > 240
                || embodiment_id.chars().any(char::is_control))
        {
            bail!("Explicit bounded Matrix body reference required");
        }
        Ok(())
    }
}

impl InteractionConfig {
    pub fn entry(&self) -> SessionKey {
        SessionKey::new(self.chat_id, Some(self.topic_id))
    }

    /// The topics that this configuration names, which no new one may take.
    pub(crate) fn reserved(&self) -> Vec<i64> {
        let named = self.targets.iter().map(|target| target.topic_id);
        let named = named.chain(self.arbiter_topics.iter().map(|topic| topic.topic_id));
        let distinct: std::collections::BTreeSet<_> = named.collect();
        distinct.into_iter().collect()
    }

    /// The harness selected for the general conversation; Codex when omitted.
    pub(crate) fn general_harness(&self) -> crate::execution::Harness {
        self.general_harness
            .unwrap_or(crate::execution::Harness::Codex)
    }

    /// The harness selected for topics Gateway sees from now on, if any.
    pub(crate) fn new_topic_harness(&self) -> Option<crate::execution::Harness> {
        self.new_topic_harness
    }

    /// The Claude worker that serves the general conversation when the owner
    /// selected Claude for it.
    pub(crate) fn general_claude(&self, key: SessionKey) -> Option<&ForegroundConfig> {
        (key == self.entry() && self.general_harness() == crate::execution::Harness::Claude)
            .then_some(self.claude_foreground.as_ref())
            .flatten()
            .filter(|worker| worker.interaction_direct)
    }

    /// The selected integrator reads its mailbox without a model; see
    /// docs/interaction-matrix.md#mailbox-distribution.
    pub fn mailbox_observation(&self) -> bool {
        self.matrix_mailbox_observation
            .unwrap_or(self.matrix_inbox_channel.is_some())
            && self.matrix_inbox_channel.is_some()
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(seconds) = self.idle_status_card_seconds {
            anyhow::ensure!(
                IDLE_STATUS_CARD_SECONDS.contains(&seconds),
                "interaction.idle_status_card_seconds must be between 5 and 300"
            );
        }
        if let Some(a) = &self.artifact_store
            && (!a.directory.is_absolute()
                || a.directory.parent().is_none()
                || !(1..=168).contains(&a.retention_hours)
                || !(1..=256 * 1024 * 1024).contains(&a.max_file_bytes)
                || a.max_total_bytes < a.max_file_bytes
                || a.max_total_bytes > 4 * 1024 * 1024 * 1024)
        {
            bail!("Invalid explicit artifact storage placement or retention limits");
        }
        if let Some(workspace) = &self.topic_workspace_root {
            anyhow::ensure!(
                workspace.is_absolute()
                    && workspace.to_str().is_some_and(|path| path.len() <= 4096),
                "Independent topic workspace must be an absolute UTF-8 path"
            );
        }
        if let Some(pack) = &self.expression_pack {
            pack.validate()?;
        }
        if let Some(projection) = &self.private_projection {
            projection.validate()?;
        }
        if let Some(repair) = &self.alerts_repair {
            repair.validate()?;
            anyhow::ensure!(
                self.private_projection
                    .as_ref()
                    .is_none_or(|p| p.task_id != repair.task_id),
                "Fixed owner actions require distinct Reports tasks"
            );
        }
        anyhow::ensure!(
            match self.general_harness() {
                crate::execution::Harness::Codex => true,
                crate::execution::Harness::Claude => self
                    .claude_foreground
                    .as_ref()
                    .is_some_and(|worker| worker.interaction_direct),
                _ => false,
            },
            "The general conversation is served by Codex or by an interaction-direct Claude worker"
        );
        anyhow::ensure!(
            match self.new_topic_harness {
                None | Some(crate::execution::Harness::Codex) => true,
                Some(crate::execution::Harness::Claude) => self
                    .claude_foreground
                    .as_ref()
                    .is_some_and(|worker| worker.interaction_direct),
                Some(_) => false,
            },
            "interaction.new_topic_harness is codex or claude; claude requires an interaction-direct claude_foreground"
        );
        if self.human_id <= 0 || self.chat_id == 0 || self.topic_id <= 0 {
            bail!("Invalid interaction owner or entry");
        }
        anyhow::ensure!(
            self.claude_quota_resume_topics.topics.len() <= 8
                && (!self.claude_quota_resume_topics.all
                    || self.claude_quota_resume_topics.topics.is_empty())
                && self.claude_quota_resume_topics.topics.iter().all(|id| {
                    *id > 0
                        && *id != self.topic_id
                        && self
                            .portable_route(SessionKey::new(self.chat_id, Some(*id)))
                            .is_some_and(|(engine, _)| engine == ForegroundEngine::Claude)
                }),
            "Claude quota recovery requires explicitly selected owned Claude work topics"
        );
        anyhow::ensure!(
            self.muse_quota_resume_topics.topics.len() <= 8
                && (!self.muse_quota_resume_topics.all
                    || self.muse_quota_resume_topics.topics.is_empty())
                && self.muse_quota_resume_topics.topics.iter().all(|id| {
                    *id > 0
                        && *id != self.topic_id
                        && self
                            .portable_route(SessionKey::new(self.chat_id, Some(*id)))
                            .is_some_and(|(engine, _)| engine == ForegroundEngine::Muse)
                }),
            "Muse quota recovery requires explicitly selected owned Muse work topics"
        );
        anyhow::ensure!(
            self.antigravity_quota_resume_topics.topics.len() <= 8
                && (!self.antigravity_quota_resume_topics.all
                    || self.antigravity_quota_resume_topics.topics.is_empty())
                && self
                    .antigravity_quota_resume_topics
                    .topics
                    .iter()
                    .all(|id| {
                        *id > 0
                            && *id != self.topic_id
                            && self
                                .portable_route(SessionKey::new(self.chat_id, Some(*id)))
                                .is_some_and(|(engine, worker)| {
                                    engine == ForegroundEngine::Antigravity && worker.agy_cli
                                })
                    }),
            "Antigravity quota recovery requires explicitly selected owned agy work topics"
        );
        let mut arbiters = std::collections::HashSet::new();
        for arbiter in &self.arbiter_topics {
            arbiter.validate()?;
            anyhow::ensure!(
                arbiter.topic_id != self.topic_id && arbiters.insert(arbiter.topic_id),
                "Arbiter topics must be distinct work topics, never the integrating entry"
            );
        }
        anyhow::ensure!(
            [
                &self.muse_foreground,
                &self.qwen_foreground,
                &self.minimax_foreground,
            ]
            .into_iter()
            .flatten()
            .all(|worker| worker.new_core_conversation.is_none()),
            "new_core_conversation is for the bodies `/we` can ask: Claude, Goose and Antigravity"
        );
        let mut ids = std::collections::HashSet::new();
        for target in &self.targets {
            let reserved = target
                .name
                .strip_prefix('t')
                .or_else(|| target.name.strip_prefix('T'))
                .and_then(|id| id.parse::<i64>().ok());
            if reserved.is_some_and(|id| id != target.topic_id) {
                bail!("A stable topic selector cannot label another destination");
            }
            if target.topic_id <= 0
                || target.topic_id == self.topic_id
                || !ids.insert(target.topic_id)
                || target.name.is_empty()
                || target.name.chars().any(|c| {
                    c.is_whitespace()
                        || c.is_control()
                        || matches!(c, '#' | '`' | '"' | '\'' | '<' | '>')
                })
            {
                bail!("Interaction targets require distinct topic IDs and single-token selectors");
            }
        }
        if let Some(publication) = &self.matrix_publication {
            publication.validate()?;
        }
        if let Some(socket) = &self.matrix_publication_socket
            && (self.matrix_publication.is_none() || !socket.is_absolute())
        {
            bail!("matrix_publication_socket is an absolute path, beside matrix_publication");
        }
        for foreground in [
            &self.claude_foreground,
            &self.goose_foreground,
            &self.muse_foreground,
            &self.qwen_foreground,
            &self.minimax_foreground,
            &self.antigravity_foreground,
            &self.antigravity_matrix_foreground,
        ]
        .into_iter()
        .flatten()
        {
            let host = &foreground.transport;
            host.source.validate()?;
            if !matches!(host.source, MatrixDestination::Body { .. })
                || !valid_owner_command(&host.command)
                || !valid_owner_command(&foreground.worker_command)
                || !(1..=60).contains(&host.timeout_seconds)
                || host.native_funding_binding.is_some()
                || host.native_host_restrictions.is_some()
                || !cfg!(unix)
            {
                bail!("Invalid explicit native foreground configuration");
            }
            if let Some(named) = &foreground.new_core_conversation {
                anyhow::ensure!(
                    foreground
                        .new_core_key()
                        .is_some_and(|k| k != self.entry()
                            && format!("{}:{}", k.chat_id, k.thread_id) == *named),
                    "new_core_conversation is another conversation than the integrating one, as CHAT:THREAD"
                );
            }
        }
        if [
            &self.claude_foreground,
            &self.goose_foreground,
            &self.muse_foreground,
        ]
        .into_iter()
        .flatten()
        .any(|foreground| foreground.agy_cli)
            || self
                .antigravity_foreground
                .as_ref()
                .is_some_and(|foreground| foreground.agy_cli && !foreground.interaction_direct)
        {
            bail!("The agy CLI requires an explicitly selected Antigravity topic");
        }
        if [
            &self.claude_foreground,
            &self.muse_foreground,
            &self.antigravity_foreground,
            &self.antigravity_matrix_foreground,
        ]
        .into_iter()
        .flatten()
        .any(|foreground| foreground.goose_topic_store_id.is_some())
            || self.goose_foreground.as_ref().is_some_and(|foreground| {
                foreground
                    .goose_topic_store_id
                    .as_deref()
                    .is_some_and(|id| {
                        !foreground.interaction_direct
                            || !uuid::Uuid::parse_str(id)
                                .is_ok_and(|parsed| parsed.to_string() == id)
                    })
            })
        {
            bail!("Goose ACP continuity requires an explicitly selected Goose topic");
        }
        if let Some(matrix) = &self.antigravity_matrix_foreground {
            if matrix.agy_cli
                || matrix.interaction_direct
                || matrix.interaction_origin.is_some()
                || self
                    .antigravity_foreground
                    .as_ref()
                    .is_some_and(|topic| topic.transport.source != matrix.transport.source)
            {
                bail!("The private Antigravity worker must use the same signed body");
            }
        }
        if let Some(foreground) = &self.claude_foreground
            && let Some(origin) = &foreground.interaction_origin
        {
            origin.source.validate()?;
            let MatrixDestination::Body { embodiment_id, .. } = &foreground.transport.source else {
                bail!("Claude requires a signed receiving body");
            };
            if !matches!(origin.source, MatrixDestination::Body { .. })
                || origin.source.being() != foreground.transport.source.being()
                || origin.source == foreground.transport.source
                || !valid_owner_command(&origin.command)
                || !origin
                    .command
                    .ends_with(&["--we-origin".into(), embodiment_id.clone()])
                || !(1..=60).contains(&origin.timeout_seconds)
                || origin.native_funding_binding.is_some()
                || origin.native_host_restrictions.is_some()
            {
                bail!("Interaction requires a fixed same-being Claude route");
            }
        }
        if [
            &self.goose_foreground,
            &self.muse_foreground,
            &self.antigravity_foreground,
            &self.qwen_foreground,
            &self.minimax_foreground,
        ]
        .into_iter()
        .flatten()
        .any(|foreground| foreground.interaction_origin.is_some())
        {
            bail!("A signed Interaction origin is only supported for Claude");
        }
        if let Some(transport) = &self.matrix_transport {
            if let Some(restrictions) = &transport.native_host_restrictions {
                restrictions.validate()?;
            }
            for restrictions in transport.native_attention_host_restrictions.values() {
                restrictions.validate()?;
            }
            transport.source.validate()?;
            if !matches!(transport.source, MatrixDestination::Body { .. })
                || !valid_owner_command(&transport.command)
                || !(1..=60).contains(&transport.timeout_seconds)
                || transport
                    .native_funding_binding
                    .as_ref()
                    .is_some_and(|path| !path.is_absolute())
            {
                bail!("Invalid explicit bounded Matrix host transport configuration");
            }
            #[cfg(not(unix))]
            bail!("Matrix host transport currently requires Unix process groups");
        }
        if let Some(channel) = &self.matrix_inbox_channel {
            if self.matrix_transport.is_none()
                || channel.is_empty()
                || channel.len() > 128
                || !channel
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
            {
                bail!("Select one bounded owner inbox channel with its existing host transport");
            }
        }
        if self.matrix_mailbox_observation == Some(true) && self.matrix_inbox_channel.is_none() {
            bail!("Continuous mailbox observation requires an owner-selected inbox");
        }
        for target in &self.targets {
            if target
                .harness
                .is_some_and(crate::execution::Harness::is_portable)
                && self
                    .portable_route(SessionKey::new(self.chat_id, Some(target.topic_id)))
                    .is_none()
            {
                bail!("The routed harness requires its configured direct worker");
            }
        }
        // Duplicate human labels remain resolvable through #t<topic_id>.
        Ok(())
    }

    pub(crate) fn foreground(&self, engine: ForegroundEngine) -> Option<&ForegroundConfig> {
        match engine {
            ForegroundEngine::Claude => self.claude_foreground.as_ref(),
            ForegroundEngine::Goose => self.goose_foreground.as_ref(),
            ForegroundEngine::Muse => self.muse_foreground.as_ref(),
            ForegroundEngine::Qwen => self.qwen_foreground.as_ref(),
            ForegroundEngine::MiniMax => self.minimax_foreground.as_ref(),
            ForegroundEngine::Antigravity => self.antigravity_foreground.as_ref(),
        }
    }

    pub(crate) fn matrix_foreground(&self, engine: ForegroundEngine) -> Option<&ForegroundConfig> {
        if engine == ForegroundEngine::Antigravity
            && let Some(matrix) = &self.antigravity_matrix_foreground
        {
            return Some(matrix);
        }
        self.foreground(engine)
            .filter(|worker| engine != ForegroundEngine::Muse && !worker.agy_cli)
    }

    /// Whether Gateway may continue a verified Claude quota cut in this topic.
    pub(crate) fn claude_quota_resume(&self, topic: i64) -> bool {
        let selected = &self.claude_quota_resume_topics;
        topic > 0
            && topic != self.topic_id
            && (selected.all || selected.topics.contains(&topic))
            && self
                .portable_route(SessionKey::new(self.chat_id, Some(topic)))
                .is_some_and(|(engine, _)| engine == ForegroundEngine::Claude)
    }

    /// The owner's topic selection for a portable provider's quota
    /// continuation: Muse, or Antigravity through the agy CLI.
    fn provider_quota_selection(
        &self,
        engine: ForegroundEngine,
    ) -> Option<&ClaudeQuotaResumeTopics> {
        match engine {
            ForegroundEngine::Muse => Some(&self.muse_quota_resume_topics),
            ForegroundEngine::Antigravity => Some(&self.antigravity_quota_resume_topics),
            _ => None,
        }
    }

    /// Whether Gateway may continue a verified quota refusal before work of
    /// this portable provider (Muse or agy) in this topic.
    pub(crate) fn provider_quota_resume(&self, engine: ForegroundEngine, topic: i64) -> bool {
        let Some(selected) = self.provider_quota_selection(engine) else {
            return false;
        };
        topic > 0
            && topic != self.topic_id
            && (selected.all || selected.topics.contains(&topic))
            && self
                .portable_route(SessionKey::new(self.chat_id, Some(topic)))
                .is_some_and(|(routed, worker)| {
                    routed == engine && (engine != ForegroundEngine::Antigravity || worker.agy_cli)
                })
    }

    pub(crate) fn portable_route(
        &self,
        key: SessionKey,
    ) -> Option<(ForegroundEngine, &ForegroundConfig)> {
        if key.chat_id != self.chat_id {
            return None;
        }
        let harness = self
            .targets
            .iter()
            .find(|target| target.topic_id == key.thread_id)?
            .harness?;
        let engine = ForegroundEngine::for_harness(harness)?;
        let config = self
            .foreground(engine)
            .filter(|config| config.interaction_direct)?;
        Some((engine, config))
    }

    pub(crate) fn supports_visible_handoff(&self, key: SessionKey) -> bool {
        self.codex_visible_handoff(key)
            || self.portable_route(key).is_some_and(|(engine, config)| {
                engine != ForegroundEngine::Muse && config.supports_attributed_handoffs(engine)
            })
    }

    /// A Codex-served destination in this chat reports a visible handoff
    /// through Gateway topic notices instead of a portable adapter report.
    /// Its native progress stays private; the notices carry the request,
    /// its state and the canonical completed result.
    pub(crate) fn codex_visible_handoff(&self, key: SessionKey) -> bool {
        use crate::execution::Harness;
        if key.chat_id != self.chat_id {
            return false;
        }
        match self
            .targets
            .iter()
            .find(|target| target.topic_id == key.thread_id)
        {
            Some(target) => matches!(target.harness, None | Some(Harness::Codex)),
            None => key == self.entry(),
        }
    }

    /// The consult-only policy of a topic in this chat, if it is an arbiter.
    pub(crate) fn arbiter(&self, key: SessionKey) -> Option<&arbiter::ArbiterTopic> {
        if key.chat_id != self.chat_id {
            return None;
        }
        self.arbiter_topics
            .iter()
            .find(|topic| topic.topic_id == key.thread_id)
    }

    pub fn target(&self, topic: i64) -> Option<SessionKey> {
        self.targets
            .iter()
            .find(|t| t.topic_id == topic)
            .map(|_| SessionKey::new(self.chat_id, Some(topic)))
    }

    pub fn resolve(&self, selector: &str) -> Vec<SessionKey> {
        let all = self.targets.iter().map(|t| {
            let key = SessionKey::new(self.chat_id, Some(t.topic_id));
            (t.topic_id, t.name.as_str().into(), key)
        });
        daimon_engine_flag::called(selector, all)
    }
}

pub(crate) fn native_claude_goal(text: &str) -> bool {
    let text = text.trim_end();
    text == "/goal"
        || text.strip_prefix("/goal ").is_some_and(|condition| {
            !condition.trim().is_empty() && condition.chars().count() <= 4000
        })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ClaudeGoalResume {
    pub pause: String,
    pub receipt: String,
    pub condition: String,
    pub native: String,
    pub scope: String,
}

pub use daimon_engine_flag::explicit_selector;

/// Original Telegram update or authenticated conversation UUID. The wire type
/// preserves the source namespace; conversation IDs never become fake updates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum InputReference {
    Telegram(i64),
    Conversation(String),
}
impl InputReference {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Telegram(id) if *id >= 0 => Ok(()),
            Self::Conversation(id)
                if uuid::Uuid::parse_str(id)
                    .ok()
                    .is_some_and(|v| v.to_string() == *id) =>
            {
                Ok(())
            }
            _ => bail!("Invalid original input reference"),
        }
    }
    pub fn update(&self) -> Option<i64> {
        if let Self::Telegram(id) = self {
            Some(*id)
        } else {
            None
        }
    }
    pub fn event(&self) -> String {
        match self {
            Self::Telegram(id) => id.to_string(),
            Self::Conversation(id) => id.clone(),
        }
    }
}
impl From<i64> for InputReference {
    fn from(id: i64) -> Self {
        Self::Telegram(id)
    }
}
impl std::fmt::Display for InputReference {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.event())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReturnRoute {
    pub chat_id: i64,
    pub thread_id: i64,
    pub message_id: Option<i64>,
}

/// Authenticated public human ingress retained alongside the exact original.
/// Only the owner-local ingress adapter constructs this; browser input has no
/// field for supplying it. Quoted/public context remains untrusted source data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TribuSource {
    pub record: serde_json::Value,
}
impl TribuSource {
    pub fn validate(&self, human: i64) -> Result<()> {
        let r = &self.record;
        let digest = |v: &serde_json::Value| {
            v.as_str().is_some_and(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
        };
        if r["schema"] != "dm.tribu-human-request/v1"
            || r["human"]["telegram_id"] != human
            || r["attestation"]["kind"] != "authenticated-telegram-ingress"
            || !digest(&r["id"])
            || !digest(&r["revision"])
            || r["being_ref"].as_str().is_none_or(str::is_empty)
            || r["text"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty() || s.len() > 32 * 1024 || s.contains('\0'))
            || serde_json::to_vec(r)?.len() > 128 * 1024
        {
            bail!("Invalid bounded authenticated Tribu source");
        }
        Ok(())
    }
    pub fn input_id(&self, entry: SessionKey) -> String {
        // Revision and native generation never mint a second activation.
        Self::identity(
            self.record["being_ref"].as_str().unwrap_or_default(),
            self.record["id"].as_str().unwrap_or_default(),
            entry,
        )
    }
    pub fn identity(being_ref: &str, source_id: &str, entry: SessionKey) -> String {
        let identity = serde_json::json!([being_ref, source_id, entry]);
        uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, identity.to_string().as_bytes()).to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInput {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub telegram_files: Vec<crate::files::FileReference>,
    /// Additional direct Telegram updates included in the same native original.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub telegram_album_members: Vec<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tribu_source: Option<TribuSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcription: Option<crate::voice::TranscriptSource>,
    pub channel: String,
    pub event_id: String,
    pub update_id: Option<i64>,
    pub human_id: i64,
    pub target_sessions: Vec<i64>,
    pub origin: ReturnRoute,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "requests", rename_all = "snake_case")]
pub enum RequestRelation {
    New,
    Amends(Vec<String>),
    Context(Vec<String>),
}

impl RequestRelation {
    pub fn requests(&self) -> &[String] {
        match self {
            Self::New => &[],
            Self::Amends(ids) | Self::Context(ids) => ids,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionLimit {
    pub window: Option<String>,
    pub resets_at: Option<i64>,
}

/// Render the selected session-authored payload without importing unrelated
/// creation context. Admission and dispatch use these same immutable fields.
pub(crate) fn portable_handoff_packet(
    instruction: &Instruction,
    author: &serde_json::Value,
) -> Result<String> {
    let packet = format!(
        "[Interaction controller]\nSession-authored context for the selected owned conversation. \
         Preserve its attribution and restrictions. Historical context does not authorize replay or impersonate the human.\n\
         Transport provenance: {}\nCurrent instruction: {}\nRelation: {}\nAddressed requests: {}\n\
         Current attributed input:\n{}\n\
         Return your answer followed by <daimon-result>{{\"requests\":[addressed request IDs],\"covered\":[instruction IDs incorporated],\"completed\":[finished request IDs],\"deferred\":[unaddressed instruction IDs]}}</daimon-result>. Use actual IDs only. Unfinished work is not completion.",
        serde_json::to_string(author)?,
        instruction.id,
        serde_json::to_string(&instruction.relation)?,
        serde_json::to_string(&instruction.requests)?,
        instruction.text,
    );
    anyhow::ensure!(
        packet.len() <= 16 * 1024,
        "The complete handoff exceeds the portable packet byte limit"
    );
    Ok(packet)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instruction {
    pub id: String,
    pub input_id: String,
    pub human_id: i64,
    pub target_session: i64,
    pub target: SessionKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) target_execution: Option<crate::execution::ExecutionBinding>,
    pub sequence: i64,
    pub relation: RequestRelation,
    pub requests: Vec<String>,
    pub text: String,
    pub origin: ReturnRoute,
    pub phase: TransportPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subscription_limit: Option<SubscriptionLimit>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub context_unavailable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub goal_control_unavailable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) claude_goal_control: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) claude_goal_resume: Option<ClaudeGoalResume>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_tool_declined: bool,
    /// Captured for this dispatch attempt; async continuations must not adopt a
    /// later admission generation. Only explicit known-unsent recovery clears it.
    #[serde(default)]
    pub admission_epoch: Option<String>,
    pub local_turn: Option<i64>,
    pub native_thread: Option<String>,
    pub native_turn: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub native_input_accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) native_muse_command_id: Option<uuid::Uuid>,
    /// Owner recovery must resume this Claude session before exposing the input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) recovered_claude_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) codex_recovery_refusal: Option<CodexRecoveryRefusal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) codex_successor_reservation: Option<CodexSuccessorReservation>,
    /// The owner retired this never-exposed original (`input retire-unsent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) owner_retirement: Option<serde_json::Value>,
    /// The new core owns the target and took this original from the flag
    /// journal (#1785): `{journal, previous_phase, at}`. It is settled here,
    /// so no queue recovery of this Gateway admits it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) new_core_journal: Option<serde_json::Value>,
    /// What the move of its target closed: `{act, at, as}`. It is never handed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) moved: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct CodexRecoveryRefusal {
    pub local_turn: i64,
    pub previous_native: String,
    pub checkpoint_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CodexSuccessorReservation {
    pub id: uuid::Uuid,
    pub previous_native: String,
    pub checkpoint_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_turn: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_native: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportPhase {
    Queued,
    Submitting,
    Steering,
    Accepted,
    Uncertain,
    Rejected,
    RetainedUnsent,
    Cancelled,
}

impl TransportPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Submitting => "submitting",
            Self::Steering => "steering",
            Self::Accepted => "accepted",
            Self::Uncertain => "uncertain",
            Self::Rejected => "rejected",
            Self::RetainedUnsent => "retained_unsent",
            Self::Cancelled => "cancelled",
        }
    }
}

impl TryFrom<&str> for TransportPhase {
    type Error = anyhow::Error;
    fn try_from(value: &str) -> Result<Self> {
        Ok(match value {
            "queued" => Self::Queued,
            "submitting" => Self::Submitting,
            "steering" => Self::Steering,
            "accepted" => Self::Accepted,
            "uncertain" => Self::Uncertain,
            "rejected" => Self::Rejected,
            "retained_unsent" => Self::RetainedUnsent,
            "cancelled" => Self::Cancelled,
            _ => bail!("Unknown interaction transport state"),
        })
    }
}

/// This is the worker's declaration, never native proof of incorporation.
/// One type and one reader for the Gateway and the new core (core M4, review r9).
pub use daimon_engine_flag::Declaration as Coverage;

/// Presentation only: an empty declaration is not valid coverage, but remains
/// protocol metadata. Keep malformed text and quoted/code-fenced examples visible.
pub fn visible_answer(text: &str) -> &str {
    let Some((body, tail)) = text.trim_end().rsplit_once("\n<daimon-result>") else {
        return text;
    };
    let Some(raw) = tail.strip_suffix("</daimon-result>") else {
        return text;
    };
    if serde_json::from_str::<Coverage>(raw).is_ok() {
        body.trim_end()
    } else {
        text
    }
}

pub fn worker_result(text: &str) -> (&str, Option<Coverage>) {
    daimon_engine_flag::declaration(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_quota_resume_topics_accept_all_or_a_list() {
        let parse =
            |value: serde_json::Value| serde_json::from_value::<ClaudeQuotaResumeTopics>(value);
        assert_eq!(
            parse(serde_json::json!("all")).unwrap(),
            ClaudeQuotaResumeTopics {
                all: true,
                topics: vec![]
            }
        );
        assert_eq!(
            parse(serde_json::json!([7, 8])).unwrap(),
            ClaudeQuotaResumeTopics {
                all: false,
                topics: vec![7, 8]
            }
        );
        assert!(parse(serde_json::json!("some")).is_err());
        assert!(parse(serde_json::json!(7)).is_err());
    }

    #[test]
    fn arbiter_topics_are_configured_per_topic_and_validated() {
        let config = |arbiters: serde_json::Value| {
            serde_json::from_value::<InteractionConfig>(serde_json::json!({
                "human_id":100,"chat_id":-5,"topic_id":1,
                "targets":[{"topic_id":20,"name":"SabioGPT"},{"topic_id":21,"name":"SabioClaude"}],
                "arbiter_topics":arbiters
            }))
            .unwrap()
        };
        let limits = |topic: i64, daily: u32| {
            serde_json::json!({"topic_id":topic,
            "daily_requests_per_caller":daily,"weekly_requests_per_caller":10,
            "max_request_tokens":1500,"max_answer_tokens":2500})
        };
        let selected = config(serde_json::json!([limits(20, 2), limits(21, 3)]));
        selected.validate().unwrap();
        assert_eq!(
            selected
                .arbiter(SessionKey::new(-5, Some(20)))
                .and_then(|a| a.daily_requests_per_caller),
            Some(2)
        );
        assert_eq!(
            selected
                .arbiter(SessionKey::new(-5, Some(21)))
                .and_then(|a| a.daily_requests_per_caller),
            Some(3)
        );
        // Nor does a new topic take the number of one that is no target.
        let mut alone = config(serde_json::json!([limits(20, 2), limits(30, 2)]));
        alone.validate().unwrap();
        alone.targets.truncate(1);
        assert_eq!(alone.reserved(), [20, 30]);
        assert!(selected.arbiter(SessionKey::new(-5, Some(7))).is_none());
        assert!(selected.arbiter(SessionKey::new(-6, Some(20))).is_none());
        assert!(
            config(serde_json::json!([]))
                .arbiter(SessionKey::new(-5, Some(20)))
                .is_none()
        );
        for invalid in [
            serde_json::json!([limits(20, 2), limits(20, 3)]),
            serde_json::json!([limits(1, 2)]),
            serde_json::json!([limits(20, 0)]),
            serde_json::json!([limits(20, 11)]),
        ] {
            assert!(config(invalid).validate().is_err());
        }
    }

    #[test]
    fn only_deliberate_top_level_selectors_route() {
        assert_eq!(
            explicit_selector(" #Nexus\nContinue"),
            Some(("Nexus", "Continue"))
        );
        assert_eq!(explicit_selector("#t42"), Some(("t42", "")));
        assert_eq!(
            explicit_selector("/self#Nexus Continue"),
            Some(("Nexus", "Continue"))
        );
        assert_eq!(explicit_selector("/self#t42"), Some(("t42", "")));
        for text in [
            "> #Other do work",
            "```\n#Other\n```",
            "\"#Other do work\"",
            "Discuss #Other",
            "Discuss /self#Other",
            "> /self#Other do work",
            "#",
        ] {
            assert_eq!(explicit_selector(text), None);
        }
    }

    #[test]
    fn duplicate_names_require_stable_selection() {
        let mut cfg = InteractionConfig {
            human_id: 100,
            chat_id: 100,
            topic_id: 1,
            telegram_projection: false,
            telegram_entry_projection: false,
            native_workflow_returns: false,
            native_routed_returns: false,
            supervision: Default::default(),
            artifact_store: None,
            private_projection: None,
            alerts_repair: None,
            arbiter_topics: vec![],
            general_harness: None,
            new_topic_harness: None,
            idle_status_card_seconds: None,
            discover_owned_sessions: false,
            topic_workspace_root: None,
            expression_pack: None,
            matrix_targets: None,
            matrix_transport: None,
            claude_foreground: None,
            claude_quota_resume_topics: Default::default(),
            muse_quota_resume_topics: Default::default(),
            antigravity_quota_resume_topics: Default::default(),
            original_delivery: Default::default(),
            goose_foreground: None,
            muse_foreground: None,
            qwen_foreground: None,
            minimax_foreground: None,
            antigravity_foreground: None,
            antigravity_matrix_foreground: None,
            matrix_inbox_channel: None,
            matrix_mailbox_observation: None,
            matrix_publication: None,
            matrix_publication_socket: None,
            targets: vec![
                Target {
                    name: "Nexus".into(),
                    topic_id: 2,
                    harness: None,
                },
                Target {
                    name: "Nexus".into(),
                    topic_id: 3,
                    harness: None,
                },
            ],
        };
        cfg.validate().unwrap();
        let action = PrivateProjectionConfig {
            task_id: "publication".into(),
            command: vec!["/bin/true".into()],
            working_directory: "/code".into(),
            snapshot: "/input.json".into(),
            reconciliation: "/cursor.json".into(),
            reconciliation_return_pointer: "/return".into(),
            reconciliation_partial_pointer: "/partial".into(),
            timeout_seconds: 20,
        };
        cfg.private_projection = Some(action.clone());
        cfg.alerts_repair = Some(action);
        assert!(
            cfg.validate().is_err(),
            "One task cannot authorize both host purposes"
        );
        cfg.alerts_repair.as_mut().unwrap().task_id = "matrix-alerts".into();
        cfg.validate().unwrap();
        cfg.private_projection = None;
        cfg.alerts_repair = None;
        assert_eq!(cfg.resolve("nexus").len(), 2);
        assert_eq!(cfg.resolve("t3"), vec![SessionKey::new(100, Some(3))]);
        assert_eq!(cfg.target(1), None);
        assert_eq!(cfg.resolve("T3"), cfg.resolve("t3"));
        // Incoming-only owner configuration does not require per-peer routing.
        let mut incoming = cfg.clone();
        incoming.matrix_inbox_channel = Some("tribe".into());
        incoming.matrix_transport = Some(MatrixTransportConfig {
            command: vec!["/bin/true".into()],
            source: MatrixDestination::Body {
                being_ref: format!("dm:being:v1:{}", "A".repeat(43)),
                embodiment_id: "embodiment:source".into(),
            },
            timeout_seconds: 1,
            native_funding_binding: None,
            native_attention_host_restrictions: Default::default(),
            native_host_restrictions: None,
        });
        incoming.validate().unwrap();
        assert!(
            incoming.mailbox_observation(),
            "An owner-selected inbox reads its mailbox by default"
        );
        incoming.matrix_mailbox_observation = Some(false);
        assert!(!incoming.mailbox_observation());
        incoming.validate().unwrap();
        incoming.matrix_mailbox_observation = Some(true);
        incoming.validate().unwrap();
        let mut unselected = cfg.clone();
        assert!(!unselected.mailbox_observation());
        unselected.matrix_mailbox_observation = Some(true);
        assert!(
            unselected.validate().is_err(),
            "Explicit mailbox reading requires an owner-selected inbox"
        );
        assert!(!unselected.mailbox_observation());
        incoming.matrix_mailbox_observation = None;
        incoming.matrix_inbox_channel = None;
        // A transport alone selects live tribe members; no inbox is required.
        incoming.validate().unwrap();
        incoming.matrix_inbox_channel = Some("not a channel".into());
        assert!(incoming.validate().is_err());
        cfg.targets[0].name = "t3".into();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn coverage_is_separate_from_canonical_answer_text() {
        let (body, claim) = worker_result(
            "Answer\n<daimon-result>{\"requests\":[\"A\"],\"covered\":[\"C\"]}</daimon-result>",
        );
        assert_eq!(body, "Answer");
        assert_eq!(claim.unwrap().covered, vec!["C"]);
        let (body, claim) = worker_result(
            "Answer\n<daimon-result>{\"requests\":[\"A\"],\"covered\":[],\"recipient\":\"elsewhere\"}</daimon-result>",
        );
        assert_eq!(body, "Answer");
        assert!(claim.is_none());
        assert!(worker_result("Ordinary answer").1.is_none());
    }

    #[test]
    fn presentation_hides_empty_metadata_without_accepting_coverage() {
        let text = "Answer\n<daimon-result>{\"requests\":[],\"covered\":[],\"completed\":[],\"deferred\":[]}</daimon-result>";
        assert_eq!(visible_answer(text), "Answer");
        assert!(worker_result(text).1.is_none());
        for text in [
            "Answer\n<daimon-result>not JSON</daimon-result>",
            "Example:\n```\n<daimon-result>{\"requests\":[],\"covered\":[]}</daimon-result>\n```",
            "Answer\n<daimon-result>{\"requests\":[],\"covered\":[],\"recipient\":\"other\"}</daimon-result>",
        ] {
            assert_eq!(visible_answer(text), text);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Delivery {
    pub id: String,
    pub request_id: String,
    /// One response can address multiple work requests in the same conversation.
    /// Older retained deliveries have only their original primary request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub request_ids: Vec<String>,
    pub target: SessionKey,
    pub origin: ReturnRoute,
    pub body: String,
    pub covered: Vec<String>,
    pub declared: bool,
    pub completed: bool,
    pub current: bool,
    pub correction_pending: bool,
    /// Frozen by the backend; absence uses retained-author compatibility rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub internal: Option<bool>,
    pub phase: String,
}

impl Delivery {
    pub fn requests(&self) -> &[String] {
        if self.request_ids.is_empty() {
            std::slice::from_ref(&self.request_id)
        } else {
            &self.request_ids
        }
    }
}

#[cfg(test)]
mod native_host_restrictions_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn writable_storage_is_private_closed_and_never_allocates() {
        let selected = json!({"permissions":"work","tools":[],"environment":{},
            "codeModeLimits":{"maxHeapSizeBytes":33554432,"maxYieldTimeMs":1000},
            "processLimits":{"memoryBytes":536870912,"cpuPercent":50,"tasks":128,
                "writableStorage":{"root":"/run/private-workspace","maxBytes":33554432}}});
        let profile: NativeHostRestrictions = serde_json::from_value(selected.clone()).unwrap();
        profile.validate().unwrap();
        assert_eq!(serde_json::to_value(&profile).unwrap(), selected);
        assert!(!format!("{profile:?}").contains("private-workspace"));
        for root in ["/", "relative-workspace"] {
            let mut invalid = selected.clone();
            invalid["processLimits"]["writableStorage"]["root"] = root.into();
            assert!(
                serde_json::from_value::<NativeHostRestrictions>(invalid)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
        for bytes in [0u64, 16 * 1024 * 1024 * 1024 + 1] {
            let mut invalid = selected.clone();
            invalid["processLimits"]["writableStorage"]["maxBytes"] = bytes.into();
            assert!(
                serde_json::from_value::<NativeHostRestrictions>(invalid)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
        let mut unknown = selected;
        unknown["processLimits"]["writableStorage"]["allocate"] = true.into();
        assert!(serde_json::from_value::<NativeHostRestrictions>(unknown).is_err());
    }

    #[test]
    fn idle_status_card_is_optional_and_accepts_a_bounded_override() {
        let base = "human_id = 100\nchat_id = 100\ntopic_id = 1\n";
        let config: InteractionConfig = toml::from_str(base).unwrap();
        config.validate().unwrap();
        assert_eq!(config.idle_status_card_seconds, None);
        let config: InteractionConfig =
            toml::from_str(&format!("{base}idle_status_card_seconds = 45\n")).unwrap();
        config.validate().unwrap();
        assert_eq!(config.idle_status_card_seconds, Some(45));
        for seconds in [0, 4, 301] {
            let config: InteractionConfig =
                toml::from_str(&format!("{base}idle_status_card_seconds = {seconds}\n")).unwrap();
            assert!(config.validate().is_err(), "{seconds}");
        }
    }

    #[test]
    fn retired_static_matrix_targets_are_accepted_and_ignored() {
        // More than the old cap of sixteen, with labels it used to refuse:
        // the list is not read, so it cannot select or limit a destination.
        let listed = (0..20)
            .map(|n| {
                format!(r#"{{name="Old {n}",destination={{kind="being",being_ref="stale"}}}}"#)
            })
            .collect::<Vec<_>>()
            .join(",");
        let raw = format!(
            "human_id = 100\nchat_id = 100\ntopic_id = 1\nmatrix_targets = [{listed}]\nmatrix_transport = {{ command = [\"/bin/true\"], source = {{ kind = \"body\", being_ref = \"dm:being:v1:{}\", embodiment_id = \"embodiment:synthetic\" }}, timeout_seconds = 1 }}\n",
            "A".repeat(43)
        );
        let config: InteractionConfig = toml::from_str(&raw).unwrap();
        assert!(config.matrix_targets.is_some());
        config.validate().unwrap();
        // A transport alone selects live destinations; no static list or
        // inbox is required.
        let live: InteractionConfig =
            toml::from_str(&raw.replace(&format!("matrix_targets = [{listed}]\n"), "")).unwrap();
        assert!(live.matrix_targets.is_none());
        live.validate().unwrap();
    }

    #[test]
    fn attempt_only_inline_configuration_accepts_valid_physical_ceilings() {
        let raw = r#"
human_id = 100
chat_id = 100
topic_id = 1
matrix_inbox_channel = "tribe"
matrix_transport = { command = ["/bin/true"], source = { kind = "body", being_ref = "dm:being:v1:BEING_SUFFIX", embodiment_id = "embodiment:synthetic" }, timeout_seconds = 1, native_host_restrictions = { permissions = "messaging", tools = [{ name = "exec_command" }], environment = { PATH = "/usr/bin:/bin" }, processLimits = { memoryBytes = 1073741824, cpuPercent = 100, tasks = 128 }, codeModeLimits = { maxHeapSizeBytes = 268435456, maxYieldTimeMs = 1000 } } }
"#
        .replace("BEING_SUFFIX", &"A".repeat(43));
        let mut config: InteractionConfig = toml::from_str(&raw).unwrap();
        assert!(
            config
                .matrix_transport
                .as_ref()
                .unwrap()
                .native_funding_binding
                .is_none()
        );
        config.validate().unwrap();
        config
            .matrix_transport
            .as_mut()
            .unwrap()
            .native_host_restrictions
            .as_mut()
            .unwrap()
            .process_limits
            .as_mut()
            .unwrap()
            .memory_bytes = 0;
        assert!(
            config.validate().is_err(),
            "Physical validation remains required without funding"
        );
    }

    #[test]
    fn private_host_selection_is_closed_bounded_and_debug_redacted() {
        let selected = json!({"permissions":":read-only","tools":[],
            "environment":{"PRIVATE_FIXTURE":"value-must-not-appear-in-debug"},
            "codeModeLimits":{"maxHeapSizeBytes":33554432,"maxYieldTimeMs":1000}});
        let profile: NativeHostRestrictions = serde_json::from_value(selected.clone()).unwrap();
        profile.validate().unwrap();
        assert_eq!(serde_json::to_value(&profile).unwrap(), selected);
        assert!(!format!("{profile:?}").contains("value-must-not-appear-in-debug"));
        for (field, value) in [("maxHeapSizeBytes", 0), ("maxYieldTimeMs", 0)] {
            let mut invalid = selected.clone();
            invalid["codeModeLimits"][field] = value.into();
            assert!(
                serde_json::from_value::<NativeHostRestrictions>(invalid)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
        let mut large = profile.clone();
        large.environment.insert("large".into(), "x".repeat(65536));
        assert!(large.validate().is_err());
        let mut invalid = profile.clone();
        invalid.environment.insert("bad=key".into(), "value".into());
        assert!(invalid.validate().is_err());
        let mut unknown = selected;
        unknown["inherit"] = "all".into();
        assert!(serde_json::from_value::<NativeHostRestrictions>(unknown).is_err());
    }
}
