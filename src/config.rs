use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub goal_recovery: GoalRecoveryConfig,
    #[serde(default)]
    pub alerts: AlertsConfig,
    pub voice: Option<crate::voice::VoiceConfig>,
    pub telegram: TelegramConfig,
    pub codex: CodexConfig,
    #[serde(default = "default_db_path")]
    pub db_path: PathBuf,
    #[serde(default)]
    pub startup_admin_ids: Vec<i64>,
    #[serde(default = "default_poll_timeout_seconds")]
    pub poll_timeout_seconds: u32,
    #[serde(default = "default_edit_debounce_ms")]
    pub edit_debounce_ms: u64,
    #[serde(default = "default_max_text_chunk")]
    pub max_text_chunk: usize,
    pub tmp_dir: Option<PathBuf>,
    #[serde(default)]
    pub background_maintenance: bool,
    /// Explicit human-only admission. Omitted on ordinary listeners.
    pub tribu: Option<TribuConfig>,
    pub session_control: Option<SessionControlConfig>,
    pub activity_projection_state: Option<PathBuf>,
    pub interaction: Option<crate::interaction::InteractionConfig>,
    pub identity_prompt: Option<crate::identity_prompt::IdentityPromptConfig>,
    /// The engine flag (core M4). Absent: every conversation is this
    /// engine's and no flag store is opened.
    #[serde(default)]
    pub engine_flag: Option<crate::engine_flag::EngineFlagConfig>,
}

/// Settings that this release no longer has, as they are written in a file:
/// taken out before it is read, and said once. A body reads one same file on
/// this release and on the one before, so nothing is taken out of the file, and
/// the way back needs nothing. Who takes a setting away adds its name here; a
/// name that was never known goes on being an error where it was one.
const RETIRED: &[&str] = &[
    // The daily pass has its own timer, daimon-cluster-preventive-sysops.
    "heartbeat_preventive_sysops",
    // Every handoff starts its work in the first turn of the topic.
    "interaction.handoff_acknowledgement_topics",
    // Another provider answers only when the person says so (2026-12-08).
    "interaction.provider_fallback",
    "nexus",
];

/// The same configuration without `names`, and which of them it had.
fn without_retired(
    mut table: toml::Table,
    names: &[&'static str],
) -> (toml::Table, Vec<&'static str>) {
    fn take(table: &mut toml::Table, path: &str) -> bool {
        match path.split_once('.') {
            None => table.remove(path).is_some(),
            Some((section, rest)) => table
                .get_mut(section)
                .and_then(toml::Value::as_table_mut)
                .is_some_and(|inner| take(inner, rest)),
        }
    }
    let had = names
        .iter()
        .copied()
        .filter(|name| take(&mut table, name))
        .collect();
    (table, had)
}

/// Configuration consumed by the polling process. The same file may also
/// configure Gateway without introducing a native harness dependency here.
#[derive(Deserialize)]
pub(crate) struct TelegramPollConfig {
    pub telegram: TelegramConfig,
    pub session_control: SessionControlConfig,
    #[serde(default = "default_poll_timeout_seconds")]
    pub poll_timeout_seconds: u32,
}

impl TelegramPollConfig {
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let raw =
            fs::read_to_string(path).context("Could not read Telegram polling configuration")?;
        toml::from_str(&raw).map_err(|_| anyhow::anyhow!("Invalid Telegram polling configuration"))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GoalRecoveryConfig {
    pub enabled: bool,
    pub interval_seconds: u64,
    pub batch_size: usize,
    /// The earlier place of `[alerts.service]`, still read. Not both.
    pub alerts: Option<GoalRecoveryAlerts>,
}
impl Default for GoalRecoveryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_seconds: 60,
            batch_size: 4,
            alerts: None,
        }
    }
}

/// The Gateway's alert loop (`app::alert_loop`). Without this section it reads
/// what `[goal_recovery]` says, where both things were configured before.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlertsConfig {
    pub interval_seconds: Option<u64>,
    /// Where the incidents go. Without it only the daimon's general
    /// conversation and the topics themselves are told.
    pub service: Option<GoalRecoveryAlerts>,
}

impl Config {
    pub(crate) fn alert_service(&self) -> Option<&GoalRecoveryAlerts> {
        self.alerts
            .service
            .as_ref()
            .or(self.goal_recovery.alerts.as_ref())
    }

    pub(crate) fn alert_interval(&self) -> std::time::Duration {
        let seconds = self.alerts.interval_seconds;
        std::time::Duration::from_secs(seconds.unwrap_or(self.goal_recovery.interval_seconds))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalRecoveryAlerts {
    /// Trusted operator argv; credentials belong in its private config file.
    pub command: Vec<String>,
    pub human_id: i64,
    pub producer_id: String,
    pub receiving_scope: String,
    pub resource_ref: String,
    #[serde(default = "default_goal_alert_after")]
    pub after_seconds: i64,
}
fn default_goal_alert_after() -> i64 {
    600
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionControlConfig {
    pub socket_path: PathBuf,
    pub human_id: i64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TribuConfig {
    #[serde(default)]
    pub mode: TribuMode,
    pub socket_path: PathBuf,
    pub owner_client_file: PathBuf,
    pub being_ref: String,
    pub body_label: String,
    pub embodiment_id: String,
    pub human_id: i64,
    pub chat_id: i64,
    pub topic_id: i64,
    pub activated_after: i64,
    #[serde(default = "default_tribu_deadline")]
    pub deadline_seconds: u64,
    #[serde(default = "default_tribu_pending")]
    pub max_pending: usize,
}

/// Legacy bounded topic and integrated ingress are deliberately separate policies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TribuMode {
    #[default]
    Bounded,
    Interaction,
}

fn default_tribu_deadline() -> u64 {
    300
}
fn default_tribu_pending() -> usize {
    20
}

impl TribuConfig {
    pub fn key(&self) -> crate::models::SessionKey {
        crate::models::SessionKey::new(self.chat_id, Some(self.topic_id))
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HumanRequestLanguage {
    #[default]
    En,
    Es,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TelegramConfig {
    /// Optional transport; the shared backend and owner controls remain available.
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub external_polling: bool,
    /// Owner-selected bot for a fresh standalone Gateway. An existing journal
    /// can supply its previously identified bot when the option is omitted.
    pub external_bot_id: Option<i64>,
    pub bot_token: Option<String>,
    pub bot_token_env: Option<String>,
    pub bot_token_file: Option<PathBuf>,
    #[serde(default)]
    pub lifecycle_notifications: bool,
    /// Experimental receipt-only capture; never starts or steers a native turn.
    #[serde(default)]
    pub capture_message_reactions: bool,
    /// React to each allowed human message as soon as the Gateway receives
    /// it, so a long or blocked turn never leaves the human without a receipt.
    #[serde(default = "default_true")]
    pub acknowledge_human_messages: bool,
    #[serde(default)]
    pub human_request_language: HumanRequestLanguage,
    #[serde(default = "default_telegram_api_base")]
    pub api_base: String,
    /// Explicit trusted local Bot API storage; never inferred from API responses.
    pub local_file_root: Option<PathBuf>,
    #[serde(default = "default_true")]
    pub use_message_drafts: bool,
    #[serde(default = "default_true")]
    pub show_unfinished_messages: bool,
    pub primary_forum_chat_id: Option<i64>,
    #[serde(default)]
    pub auto_create_topics: bool,
    #[serde(default = "default_forum_sync_topics_per_poll")]
    pub forum_sync_topics_per_poll: usize,
    pub stale_topic_days: Option<i64>,
    #[serde(default)]
    pub stale_topic_action: StaleTopicAction,
    #[serde(default)]
    pub completion_notify_usernames: Vec<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum StaleTopicAction {
    #[default]
    None,
    Close,
    Delete,
}

impl StaleTopicAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Close => "close",
            Self::Delete => "delete",
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct CodexConfig {
    #[serde(default = "default_codex_binary")]
    pub binary: PathBuf,
    #[serde(default)]
    pub shared_app_server: bool,
    #[serde(default)]
    pub auto_attach_latest_history: bool,
    pub default_cwd: PathBuf,
    pub default_model: Option<String>,
    /// Named native model profiles selected by exact local conversation key.
    #[serde(default)]
    pub session_profiles: Vec<SessionModelProfile>,
    /// Owner-selected per-topic Home publisher tool; a topic without its grant
    /// file gets no tool and an unchanged thread request.
    #[serde(default)]
    pub home_publisher: Option<crate::home_publisher::HomePublisherSelection>,
    pub default_reasoning_effort: Option<String>,
    #[serde(default = "default_sandbox")]
    pub default_sandbox: String,
    #[serde(default = "default_approval")]
    pub default_approval: String,
    #[serde(default = "default_search_mode")]
    pub default_search_mode: SearchMode,
    #[serde(default)]
    pub default_add_dirs: Vec<PathBuf>,
    #[serde(default)]
    pub seed_workspaces: Vec<PathBuf>,
    #[serde(default = "default_true")]
    pub import_desktop_history: bool,
    #[serde(default = "default_true")]
    pub import_cli_history: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionModelProfile {
    pub chat_id: i64,
    pub topic_id: i64,
    pub profile: String,
    pub reasoning_effort: Option<String>,
}

impl SessionModelProfile {
    pub fn key(&self) -> crate::models::SessionKey {
        crate::models::SessionKey::new(self.chat_id, Some(self.topic_id))
    }

    pub fn validate(&self) -> Result<()> {
        if self.chat_id == 0
            || self.topic_id < 0
            || self.profile.is_empty()
            || self.profile.len() > 64
            || !self
                .profile
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
            || self.reasoning_effort.as_deref().is_some_and(|v| {
                !matches!(
                    v,
                    "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
                )
            })
        {
            bail!("Invalid scoped native model profile");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SearchMode {
    Disabled,
    #[default]
    Live,
    Cached,
}

impl SearchMode {
    pub fn as_codex_value(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Live => "live",
            Self::Cached => "cached",
        }
    }
}

impl Config {
    pub fn load(path: PathBuf) -> Result<Self> {
        Self::load_with_role(path, false, true)
    }

    pub fn load_gateway(path: PathBuf) -> Result<Self> {
        Self::load_with_role(path, true, true)
    }

    pub(crate) fn load_gateway_preflight(path: PathBuf) -> Result<Self> {
        Self::load_with_role(path, true, false)
    }

    /// The settings of an installed file as they are, without checking or
    /// preparing anything of the host: those that are retired taken out.
    pub(crate) fn read(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config {}", path.display()))?;
        let parsed = || format!("failed to parse config {}", path.display());
        let (table, had) = without_retired(raw.parse().with_context(parsed)?, RETIRED);
        if !had.is_empty() {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| {
                tracing::warn!(settings = ?had, "These settings are no longer used and are ignored")
            });
        }
        // Read from the text where nothing was taken out: an error names its line.
        match had.is_empty() {
            true => toml::from_str(&raw),
            false => table.try_into(),
        }
        .with_context(parsed)
    }

    fn load_with_role(path: PathBuf, dedicated_gateway: bool, prepare: bool) -> Result<Self> {
        let mut config = Self::read(&path)?;
        if dedicated_gateway {
            let telegram = &config.telegram;
            anyhow::ensure!(
                !telegram.enabled || telegram.external_polling,
                "Daimon Gateway requires external or disabled Telegram transport"
            );
            anyhow::ensure!(
                telegram.bot_token.is_none()
                    && telegram.bot_token_env.is_none()
                    && telegram.bot_token_file.is_none(),
                "Configure Telegram bot credentials only in TeleDaimon"
            );
        }
        config.validate(prepare)?;
        Ok(config)
    }

    fn validate(&mut self, prepare: bool) -> Result<()> {
        if let Some(identity) = &self.identity_prompt {
            identity.validate()?;
        }
        if !(5..=3600).contains(&self.goal_recovery.interval_seconds)
            || !(1..=16).contains(&self.goal_recovery.batch_size)
        {
            bail!("Goal recovery interval must be 5..=3600 seconds and batch_size 1..=16");
        }
        if !(5..=3600).contains(&self.alert_interval().as_secs()) {
            bail!("Alerts interval must be 5..=3600 seconds");
        }
        if self.alerts.service.is_some() && self.goal_recovery.alerts.is_some() {
            bail!("Configure the Alerts service once: [alerts.service] or [goal_recovery.alerts]");
        }
        if let Some(alerts) = self.alert_service() {
            let safe = |s: &str| {
                !s.is_empty()
                    && s.len() <= 128
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            };
            if alerts.command.is_empty()
                || alerts.command.len() > 16
                || alerts
                    .command
                    .iter()
                    .any(|s| s.is_empty() || s.len() > 4096 || s.contains('\0'))
                || alerts.human_id <= 0
                || !(60..=86400).contains(&alerts.after_seconds)
                || !safe(&alerts.producer_id)
                || !safe(&alerts.receiving_scope)
                || !safe(&alerts.resource_ref)
            {
                bail!("Invalid scoped Alerts configuration");
            }
        }
        if let Some(publisher) = &self.codex.home_publisher {
            publisher.validate()?;
        }
        let mut profile_keys = std::collections::HashSet::new();
        for profile in &self.codex.session_profiles {
            profile.validate()?;
            if !profile_keys.insert(profile.key()) {
                bail!("Duplicate native model profile for a conversation");
            }
        }
        if let Some(voice) = &self.voice {
            voice.validate()?;
            if self.interaction.is_none() {
                bail!("Voice requires an explicit interaction profile");
            }
        }
        if let Some(interaction) = &self.interaction {
            interaction.validate()?;
            if interaction.matrix_targets.is_some() {
                static IGNORED: std::sync::Once = std::sync::Once::new();
                IGNORED.call_once(|| {
                    tracing::warn!(
                        "interaction.matrix_targets is ignored: Matrix destinations are the being's live signed tribe membership and mailbox bindings, resolved at send time"
                    )
                });
            }
            if !self.codex.shared_app_server {
                bail!("Interaction requires the selected shared native App Server");
            }
            if self.tribu.as_ref().is_some_and(|p| {
                p.mode == TribuMode::Bounded
                    && (p.key() == interaction.entry()
                        || interaction.target(p.topic_id).is_some()
                            && p.chat_id == interaction.chat_id)
            }) {
                bail!("Interaction entry/targets cannot overlap the bounded I/O profile");
            }
        }

        if self.session_control.as_ref().is_some_and(|c| {
            !c.socket_path.is_absolute() || c.human_id <= 0 || !self.codex.shared_app_server
        }) {
            bail!("Invalid owner-local session control configuration");
        }

        if let Some(policy) = &self.tribu {
            if policy.mode == TribuMode::Interaction
                && self
                    .interaction
                    .as_ref()
                    .is_none_or(|i| i.entry() != policy.key() || i.human_id != policy.human_id)
            {
                bail!(
                    "Integrated Tribu ingress requires the existing Interaction entry and paired human"
                );
            }
            if !policy.socket_path.is_absolute()
                || !policy.owner_client_file.is_absolute()
                || policy.human_id <= 0
                || policy.chat_id == 0
                || policy.topic_id <= 0
                || policy.activated_after <= 0
                || policy.deadline_seconds == 0
                || policy.deadline_seconds > 300
                || policy.max_pending == 0
                || policy.max_pending > 100
                || policy.being_ref.is_empty()
                || policy.body_label.is_empty()
                || policy.embodiment_id.is_empty()
                || !self.codex.shared_app_server
            {
                bail!("invalid Tribu admission configuration");
            }
        }
        if !self.codex.default_cwd.is_absolute() {
            bail!("codex.default_cwd must be an absolute path");
        }
        if !self.codex.default_cwd.is_dir() {
            bail!(
                "codex.default_cwd must point to an existing directory: {}",
                self.codex.default_cwd.display()
            );
        }
        self.codex.default_cwd =
            normalize_path(fs::canonicalize(&self.codex.default_cwd).with_context(|| {
                format!(
                    "failed to canonicalize {}",
                    self.codex.default_cwd.display()
                )
            })?);

        for dir in &mut self.codex.default_add_dirs {
            if !dir.is_absolute() {
                bail!("codex.default_add_dirs entries must be absolute paths");
            }
            *dir = normalize_path(
                fs::canonicalize(&*dir)
                    .with_context(|| format!("failed to canonicalize {}", dir.display()))?,
            );
            if !dir.is_dir() {
                bail!(
                    "codex.default_add_dirs entry is not a directory: {}",
                    dir.display()
                );
            }
        }

        for workspace in &mut self.codex.seed_workspaces {
            if !workspace.is_absolute() {
                bail!("codex.seed_workspaces entries must be absolute paths");
            }
            *workspace = normalize_path(
                fs::canonicalize(&*workspace)
                    .with_context(|| format!("failed to canonicalize {}", workspace.display()))?,
            );
            if !workspace.is_dir() {
                bail!(
                    "codex.seed_workspaces entry is not a directory: {}",
                    workspace.display()
                );
            }
        }

        if let Some(tmp_dir) = &mut self.tmp_dir {
            if !tmp_dir.is_absolute() {
                bail!("tmp_dir must be an absolute path");
            }
            if prepare {
                fs::create_dir_all(&tmp_dir)
                    .with_context(|| format!("failed to create tmp_dir {}", tmp_dir.display()))?;
            }
            if tmp_dir.try_exists()? {
                anyhow::ensure!(tmp_dir.is_dir(), "tmp_dir must be a directory");
                *tmp_dir =
                    normalize_path(fs::canonicalize(&tmp_dir).with_context(|| {
                        format!("failed to canonicalize {}", tmp_dir.display())
                    })?);
            }
        }

        if self.telegram.enabled && !self.telegram.external_polling {
            let token = self.telegram.resolve_token()?;
            if token.trim().is_empty() {
                bail!("telegram bot token is empty");
            }
        }
        if self.telegram.external_polling && self.telegram.enabled && self.session_control.is_none()
        {
            bail!("External Telegram polling requires the owner control socket");
        }
        if self.telegram.external_bot_id.is_some_and(|id| id <= 0) {
            bail!("External Telegram bot ID must be positive");
        }
        if let Some(days) = self.telegram.stale_topic_days {
            if days < 1 {
                bail!("telegram.stale_topic_days must be >= 1 when set");
            }
        }
        if self.telegram.forum_sync_topics_per_poll == 0 {
            bail!("telegram.forum_sync_topics_per_poll must be >= 1");
        }
        let mut completion_notify_usernames = Vec::new();
        for username in &self.telegram.completion_notify_usernames {
            let username = normalize_completion_notify_username(username)?;
            if !completion_notify_usernames
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&username))
            {
                completion_notify_usernames.push(username);
            }
        }
        self.telegram.completion_notify_usernames = completion_notify_usernames;

        if self.codex.binary.as_os_str().is_empty() {
            bail!("codex.binary must not be empty");
        }
        self.codex.binary = resolve_binary_path(&self.codex.binary)?;

        Ok(())
    }
}

impl TelegramConfig {
    pub fn resolve_token(&self) -> Result<String> {
        if let Some(path) = &self.bot_token_file {
            let mut options = fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let mut file = options
                .open(path)
                .context("failed to open telegram token file")?;
            let info = file
                .metadata()
                .context("failed to inspect telegram token file")?;
            if !info.is_file() || info.len() > 4096 {
                bail!("telegram token file must be a small regular file");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if info.mode() & 0o077 != 0 || info.uid() != unsafe { libc::geteuid() } {
                    bail!("telegram token file must be owner-only");
                }
            }
            let mut token = String::new();
            use std::io::Read;
            file.by_ref()
                .take(4097)
                .read_to_string(&mut token)
                .context("failed to read telegram token file")?;
            if token.len() > 4096
                || token.trim().is_empty()
                || token.trim().chars().any(char::is_whitespace)
            {
                bail!("telegram token file must contain one nonempty token");
            }
            return Ok(token.trim().to_string());
        }
        if let Some(token) = &self.bot_token {
            return Ok(token.clone());
        }
        if let Some(env_name) = &self.bot_token_env {
            return std::env::var(env_name)
                .with_context(|| format!("failed to read telegram token from env {env_name}"));
        }
        bail!("configure telegram.bot_token_file, telegram.bot_token or telegram.bot_token_env")
    }
}

fn default_db_path() -> PathBuf {
    PathBuf::from("telecodex.sqlite3")
}

fn default_poll_timeout_seconds() -> u32 {
    30
}

fn default_edit_debounce_ms() -> u64 {
    900
}

fn default_max_text_chunk() -> usize {
    3500
}

fn default_telegram_api_base() -> String {
    "https://api.telegram.org".to_string()
}

fn default_true() -> bool {
    true
}

fn default_forum_sync_topics_per_poll() -> usize {
    2
}

fn default_codex_binary() -> PathBuf {
    PathBuf::from("codex")
}

fn default_sandbox() -> String {
    "workspace-write".to_string()
}

fn default_approval() -> String {
    "never".to_string()
}

fn default_search_mode() -> SearchMode {
    SearchMode::Live
}

fn normalize_completion_notify_username(input: &str) -> Result<String> {
    let username = input.trim().trim_start_matches('@');
    if username.is_empty() {
        bail!("telegram.completion_notify_usernames entries must not be empty");
    }
    if !(5..=32).contains(&username.len()) {
        bail!(
            "telegram.completion_notify_usernames entry `{}` must be 5..=32 characters",
            input
        );
    }
    if !username
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        bail!(
            "telegram.completion_notify_usernames entry `{}` must contain only letters, digits, or underscores",
            input
        );
    }
    Ok(format!("@{username}"))
}

fn resolve_binary_path(input: &Path) -> Result<PathBuf> {
    if input.is_absolute() {
        if input.is_file() {
            return Ok(normalize_binary_path(input.to_path_buf()));
        }
        bail!("codex binary does not exist: {}", input.display());
    }

    let candidates = command_candidates(input);
    for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        for candidate in &candidates {
            let joined = dir.join(candidate);
            if joined.is_file() {
                return Ok(normalize_binary_path(joined));
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let npm_dir = PathBuf::from(appdata).join("npm");
            for candidate in &candidates {
                let joined = npm_dir.join(candidate);
                if joined.is_file() {
                    return Ok(normalize_binary_path(joined));
                }
            }
        }
    }

    bail!(
        "failed to resolve executable `{}` from PATH",
        input.display()
    )
}

fn command_candidates(input: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let mut candidates = Vec::new();
        let stem = input.as_os_str().to_string_lossy();
        if !stem.contains('.') {
            for ext in [".cmd", ".exe", ".bat"] {
                candidates.push(PathBuf::from(format!("{stem}{ext}")));
            }
        }
        candidates.push(input.to_path_buf());
        candidates
    }
    #[cfg(not(windows))]
    {
        vec![input.to_path_buf()]
    }
}

fn normalize_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.as_os_str().to_string_lossy();
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

fn normalize_binary_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let normalized = normalize_path(path);
        let file_name = normalized
            .file_name()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase());
        if matches!(file_name.as_deref(), Some("codex.cmd" | "codex.bat")) {
            if let Some(exe) = find_vendored_codex_exe(&normalized) {
                return exe;
            }
        }
        return normalized;
    }

    #[allow(unreachable_code)]
    normalize_path(path)
}

#[cfg(windows)]
fn find_vendored_codex_exe(wrapper_path: &Path) -> Option<PathBuf> {
    let npm_dir = wrapper_path.parent()?;
    let candidate = npm_dir
        .join("node_modules")
        .join("@openai")
        .join("codex")
        .join("node_modules")
        .join("@openai")
        .join("codex-win32-x64")
        .join("vendor")
        .join("x86_64-pc-windows-msvc")
        .join("codex")
        .join("codex.exe");
    if candidate.is_file() {
        Some(normalize_path(candidate))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integrated_tribu_requires_exact_interaction_owner_and_entry() {
        let raw = r#"
            [telegram]
            bot_token = 'synthetic'
            [codex]
            default_cwd = '/tmp'
            shared_app_server = true
            [interaction]
            human_id = 100
            chat_id = 100
            topic_id = 1
            targets = [{name='Alpha',topic_id=7}]
            [tribu]
            mode = 'interaction'
            socket_path = '/tmp/fixture.sock'
            owner_client_file = '/tmp/fixture-owner.json'
            being_ref = 'fixture-being'
            body_label = 'fixture.codex@fixture'
            embodiment_id = 'fixture-embodiment'
            human_id = 100
            chat_id = 100
            topic_id = 1
            activated_after = 1
        "#;
        let mut config: Config = toml::from_str(raw).unwrap();
        config.codex.binary = std::env::current_exe().unwrap();
        config.validate(true).unwrap();
        for mode in ["bounded", "unknown"] {
            let selected = raw.replace("mode = 'interaction'", &format!("mode = '{mode}'"));
            let result = toml::from_str::<Config>(&selected).and_then(|mut c| {
                c.codex.binary = config.codex.binary.clone();
                c.validate(true).map_err(serde::de::Error::custom)
            });
            assert!(result.is_err());
        }
        let mut wrong_owner = config.clone();
        wrong_owner.tribu.as_mut().unwrap().human_id = 101;
        assert!(wrong_owner.validate(true).is_err());
        let mut wrong_entry = config;
        wrong_entry.tribu.as_mut().unwrap().topic_id = 7;
        assert!(wrong_entry.validate(true).is_err());
    }

    #[test]
    fn gateway_preflight_leaves_an_uncreated_temp_directory_untouched() {
        let root = tempfile::tempdir().unwrap();
        let tmp = root.path().join("run-temp");
        let config = root.path().join("gateway.toml");
        fs::write(
            &config,
            format!(
                "tmp_dir = {}\n[telegram]\nenabled = false\n[codex]\nbinary = {}\ndefault_cwd = {}\n",
                serde_json::to_string(&tmp).unwrap(),
                serde_json::to_string(&std::env::current_exe().unwrap()).unwrap(),
                serde_json::to_string(&root.path()).unwrap(),
            ),
        )
        .unwrap();
        Config::load_gateway_preflight(config.clone()).unwrap();
        assert!(!tmp.exists());
        Config::load_gateway(config).unwrap();
        assert!(tmp.is_dir());
    }

    #[test]
    fn backend_configuration_loads_without_resolving_telegram_secrets() {
        let root = tempfile::tempdir().unwrap();
        let binary = std::env::current_exe().unwrap();
        let raw = format!(
            "[telegram]\nenabled = false\nbot_token_file = {}\n[codex]\nbinary = {}\ndefault_cwd = {}\n",
            serde_json::to_string(&root.path().join("absent-secret")).unwrap(),
            serde_json::to_string(&binary).unwrap(),
            serde_json::to_string(&root.path()).unwrap(),
        );
        let path = root.path().join("backend.toml");
        fs::write(&path, &raw).unwrap();
        assert!(!Config::load(path.clone()).unwrap().telegram.enabled);
        fs::write(&path, raw.replace("enabled = false", "enabled = true")).unwrap();
        assert!(Config::load(path).is_err());
    }

    #[test]
    fn alerts_are_read_from_their_own_section_or_from_where_they_were() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("backend.toml");
        let service = "command = ['adapter']\nhuman_id = 100\nproducer_id = 'PLACE'\nreceiving_scope = 'human'\nresource_ref = 'gateway'\n";
        let load = |sections: &str| {
            let raw = format!(
                "[telegram]\nenabled = false\n[codex]\nbinary = {}\ndefault_cwd = {}\n{sections}",
                serde_json::to_string(&std::env::current_exe().unwrap()).unwrap(),
                serde_json::to_string(&root.path()).unwrap(),
            );
            fs::write(&path, raw).unwrap();
            Config::load(path.clone()).map(|c| {
                let service = c.alert_service().map(|s| s.producer_id.clone());
                (service, c.alert_interval().as_secs())
            })
        };
        let earlier = format!(
            "[goal_recovery]\nenabled = false\ninterval_seconds = 30\n[goal_recovery.alerts]\n{}",
            service.replace("PLACE", "earlier")
        );
        let own = format!(
            "[alerts]\ninterval_seconds = 45\n[alerts.service]\n{}",
            service.replace("PLACE", "own")
        );
        assert_eq!(load("").unwrap(), (None, 60));
        assert_eq!(load(&earlier).unwrap(), (Some("earlier".into()), 30));
        assert_eq!(load(&own).unwrap(), (Some("own".into()), 45));
        let mixed = format!("{own}[goal_recovery]\ninterval_seconds = 30\n");
        assert_eq!(load(&mixed).unwrap(), (Some("own".into()), 45));
        assert!(load(&format!("{own}{earlier}")).is_err(), "one service");
        assert!(load(&own.replace("45", "4")).is_err());
        assert!(load(&own.replace("human_id = 100", "human_id = 0")).is_err());
    }

    #[test]
    fn an_installed_file_with_retired_settings_starts_and_is_left_as_it_is() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("gateway.toml");
        let installed = |more: &str| {
            format!(
                "heartbeat_preventive_sysops = true\ndb_path = '{0}/db'\ntmp_dir = '{0}'\n\
                 [telegram]\nenabled = false\n[codex]\nshared_app_server = true\nbinary = '{1}'\ndefault_cwd = '{0}'\n\
                 [nexus]\noperator = '/r/nexus.py'\n[[nexus.routes]]\ntable_id = 'table'\n\
                 [interaction]\nhuman_id = 100\nchat_id = 100\ntopic_id = 1\n\
                 handoff_acknowledgement_topics = [7]\n{more}\
                 [interaction.provider_fallback]\nenabled = true\nmin_wait_seconds = 5\n",
                root.path().display(),
                std::env::current_exe().unwrap().display(),
            )
        };
        let text = installed("");
        fs::write(&path, &text).unwrap();
        let config = Config::load_gateway_preflight(path.clone()).unwrap();
        assert_eq!(config.interaction.unwrap().human_id, 100);
        // Whoever only reads it, as what moves a topic does.
        assert!(Config::read(&path).is_ok());
        // The release before reads this same file.
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        // Only what the list names: a name that was never a setting is still refused.
        fs::write(&path, installed("handoff_acknowledgment_topics = [7]\n")).unwrap();
        let refused = Config::load_gateway_preflight(path).unwrap_err();
        assert!(format!("{refused:#}").contains("handoff_acknowledgment_topics"));
    }

    #[test]
    fn a_retired_setting_is_taken_out_of_its_section_only() {
        let names = &["old", "interaction.worker.command", "interaction.gone"];
        let table: toml::Table =
            "old = 1\n[interaction]\nkept = 1\n[interaction.worker]\ncommand = 'x'\ntransport = 2\n"
                .parse()
                .unwrap();
        let (left, had) = without_retired(table, names);
        assert_eq!(had, ["old", "interaction.worker.command"]);
        let kept = "[interaction]\nkept = 1\n[interaction.worker]\ntransport = 2\n";
        assert_eq!(left, kept.parse::<toml::Table>().unwrap());
    }

    #[test]
    fn portable_defaults_require_explicit_auxiliary_opt_in() {
        let config: Config =
            toml::from_str("[telegram]\nbot_token = 'synthetic'\n[codex]\ndefault_cwd = '/tmp'\n")
                .unwrap();
        assert!(!config.background_maintenance);
        assert!(!config.telegram.lifecycle_notifications);
        assert!(!config.telegram.capture_message_reactions);
        assert!(config.telegram.acknowledge_human_messages);
        assert!(!config.codex.auto_attach_latest_history);
        assert!(!config.codex.shared_app_server);
        assert_eq!(config.codex.default_search_mode, SearchMode::Live);
        for (value, expected) in [
            ("disabled", SearchMode::Disabled),
            ("cached", SearchMode::Cached),
        ] {
            let raw = format!(
                "[telegram]\nbot_token = 'synthetic'\n[codex]\ndefault_cwd = '/tmp'\ndefault_search_mode = '{value}'\n"
            );
            let explicit: Config = toml::from_str(&raw).unwrap();
            assert_eq!(explicit.codex.default_search_mode, expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn token_file_is_private_regular_bounded_and_never_blocks_on_fifo() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bot.token");
        let config_for = |path: &Path| {
            let mut config: TelegramConfig = toml::from_str("bot_token = 'fallback'").unwrap();
            config.bot_token_file = Some(path.to_path_buf());
            config
        };
        fs::write(&path, "synthetic-token\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            config_for(&path).resolve_token().unwrap(),
            "synthetic-token"
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(config_for(&path).resolve_token().is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join("link");
        symlink(&path, &link).unwrap();
        assert!(config_for(&link).resolve_token().is_err());
        for invalid in ["".to_string(), "two tokens".to_string(), "x".repeat(4097)] {
            fs::write(&path, invalid).unwrap();
            assert!(config_for(&path).resolve_token().is_err());
        }
        let fifo = dir.path().join("fifo");
        let raw = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(raw.as_ptr(), 0o600) }, 0);
        let start = std::time::Instant::now();
        assert!(config_for(&fifo).resolve_token().is_err());
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert!(config_for(dir.path()).resolve_token().is_err());
        assert!(
            config_for(&dir.path().join("missing"))
                .resolve_token()
                .is_err()
        );
    }

    #[test]
    fn normalizes_completion_notify_usernames() {
        assert_eq!(
            normalize_completion_notify_username(" sample_user ")
                .unwrap()
                .as_str(),
            "@sample_user"
        );
        assert_eq!(
            normalize_completion_notify_username("@sample_user")
                .unwrap()
                .as_str(),
            "@sample_user"
        );
    }

    #[test]
    fn rejects_invalid_completion_notify_usernames() {
        assert!(normalize_completion_notify_username("@bad-name").is_err());
        assert!(normalize_completion_notify_username("@abc").is_err());
    }
}
