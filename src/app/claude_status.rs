//! /status for Claude topics, in the Codex /status layout.
//!
//! The selected worker reports its mode, version, pool slot, provider-observed
//! windows and context without starting a Claude session. Account identities
//! never reach this view; a pool is named by its slot.
use super::execution_status::profile_bytes;
use super::presentation::{escape_markdown_label, session_title_label, short_codex_thread_id};
use crate::interaction::InteractionConfig;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClaudeMode {
    Sdk,
    Console,
    CodeMode,
}

/// Labels of the Claude status view. Add another language as one more table.
pub(super) struct StatusLabels {
    pub heading: &'static str,
    pub harness: &'static str,
    pub state: &'static str,
    pub waiting: &'static str,
    pub cwd: &'static str,
    pub session: &'static str,
    pub model: &'static str,
    pub reasoning: &'static str,
    pub next_turn: &'static str,
    pub selected: &'static str,
    pub version: &'static str,
    pub slot: &'static str,
    pub context: &'static str,
    pub tokens: &'static str,
    pub busy: &'static str,
    pub idle: &'static str,
    pub fresh: &'static str,
    pub default: &'static str,
    pub product: &'static str,
    pub sdk: &'static str,
    pub console: &'static str,
    pub code_mode: &'static str,
    pub five_hour: &'static str,
    pub weekly: &'static str,
    /// The age of a last known reading; {age} is replaced.
    pub seen_ago: &'static str,
    /// The console's running background work; {count} is replaced.
    pub background: &'static str,
    pub background_running: &'static str,
    pub background_agent: &'static str,
    pub background_shell: &'static str,
    /// Items beyond the bounded list; {count} is replaced.
    pub background_more: &'static str,
    pub limits: &'static crate::limits::LimitLabels,
}

pub(super) const STATUS_EN: StatusLabels = StatusLabels {
    heading: "Current Telegram session",
    harness: "harness",
    state: "state",
    waiting: "messages waiting",
    cwd: "cwd",
    session: "claude session",
    model: "model",
    reasoning: "reasoning",
    next_turn: "next turn",
    selected: "selected in this topic",
    version: "claude code",
    slot: "account slot",
    context: "context",
    tokens: "tokens",
    busy: "busy",
    idle: "idle",
    fresh: "new",
    default: "default",
    product: "Claude Code",
    sdk: "Agent SDK",
    console: "persistent console",
    code_mode: "Code Mode",
    five_hour: "5h",
    weekly: "7d",
    seen_ago: "last seen {age} ago",
    background: "background work",
    background_running: "{count} running",
    background_agent: "agent",
    background_shell: "command",
    background_more: "+{count} more",
    limits: &crate::limits::LIMIT_LABELS_EN,
};

pub(super) const STATUS_ES: StatusLabels = StatusLabels {
    heading: "Sesión de Telegram actual",
    harness: "entorno",
    state: "estado",
    waiting: "mensajes en espera",
    cwd: "directorio",
    session: "sesión de claude",
    model: "modelo",
    reasoning: "razonamiento",
    next_turn: "próximo turno",
    selected: "elegido en este tema",
    version: "claude code",
    slot: "cuenta del pool",
    context: "contexto",
    tokens: "tokens",
    busy: "ocupado",
    idle: "libre",
    fresh: "nueva",
    default: "predeterminado",
    product: "Claude Code",
    sdk: "Agent SDK",
    console: "consola persistente",
    code_mode: "Code Mode",
    five_hour: "5h",
    weekly: "7d",
    seen_ago: "visto hace {age}",
    background: "trabajo en segundo plano",
    background_running: "{count} en curso",
    background_agent: "agente",
    background_shell: "comando",
    background_more: "+{count} más",
    limits: &crate::limits::LIMIT_LABELS_ES,
};

/// The status labels in the language selected for human-facing Telegram text.
pub(super) fn status_labels(
    language: crate::config::HumanRequestLanguage,
) -> &'static StatusLabels {
    match language {
        crate::config::HumanRequestLanguage::En => &STATUS_EN,
        crate::config::HumanRequestLanguage::Es => &STATUS_ES,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct UsageWindow {
    pub used_percent: f64,
    pub resets_at: i64,
    /// When the provider reported it; None for a reading taken just now.
    pub observed_at: Option<i64>,
}

/// What the selected worker observed for this topic, already bounded.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ClaudeObservation {
    pub mode: Option<ClaudeMode>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub cli_version: Option<String>,
    pub slot: Option<String>,
    pub same_account: bool,
    pub five_hour: Option<UsageWindow>,
    pub weekly: Option<UsageWindow>,
    pub context_tokens: Option<u64>,
    /// The resident console's running background work, oldest first.
    pub background: Vec<BackgroundItem>,
    /// Running items beyond the bounded list.
    pub background_overflow: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BackgroundKind {
    Agent,
    Shell,
}

/// One running background agent or command, as the console's transcript records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct BackgroundItem {
    pub kind: BackgroundKind,
    pub description: String,
    pub started_at: Option<i64>,
}

/// The worker reports at most this many items, with an overflow count.
pub(super) const BACKGROUND_ITEMS: usize = 10;

fn background(value: &Value, now: i64) -> Option<(Vec<BackgroundItem>, u64)> {
    let items = value["items"]
        .as_array()
        .filter(|items| items.len() <= BACKGROUND_ITEMS)?;
    let items = items
        .iter()
        .map(|item| {
            let kind = match item["kind"].as_str()? {
                "agent" => BackgroundKind::Agent,
                "shell" => BackgroundKind::Shell,
                _ => return None,
            };
            let description = item["description"].as_str().filter(|text| {
                !text.trim().is_empty()
                    && text.chars().count() <= 80
                    && !text.chars().any(char::is_control)
            })?;
            Some(BackgroundItem {
                kind,
                description: description.to_owned(),
                started_at: item["startedAt"]
                    .as_i64()
                    .filter(|at| *at > 0 && *at <= now + 60),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let overflow = value["overflow"]
        .as_u64()
        .filter(|count| *count <= 100_000)?;
    Some((items, overflow))
}

fn label(value: &Value, max: usize) -> Option<String> {
    value
        .as_str()
        .filter(|text| {
            !text.is_empty()
                && text.len() <= max
                && text
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-+[]".contains(c))
        })
        .map(str::to_owned)
}

fn window(value: &Value, now: i64) -> Option<UsageWindow> {
    let used = value["usedPercent"]
        .as_f64()
        .filter(|used| (0.0..=100.0).contains(used))?;
    let resets_at = value["resetsAt"].as_i64().filter(|reset| *reset > now)?;
    Some(UsageWindow {
        used_percent: used,
        resets_at,
        observed_at: value["observedAt"]
            .as_i64()
            .filter(|seen| *seen > 0 && *seen <= now + 60),
    })
}

impl ClaudeObservation {
    pub(super) fn parse(value: &Value, now: i64) -> Option<Self> {
        let mode = match value["mode"].as_str()? {
            "sdk" => ClaudeMode::Sdk,
            "console" => ClaudeMode::Console,
            "code_mode" => ClaudeMode::CodeMode,
            _ => return None,
        };
        let effort = label(&value["effort"], 16)
            .filter(|e| matches!(e.as_str(), "low" | "medium" | "high" | "xhigh" | "max"));
        Some(Self {
            mode: Some(mode),
            model: label(&value["model"], 160),
            effort,
            cli_version: label(&value["cliVersion"], 48),
            slot: value["slot"]
                .as_str()
                .filter(|slot| {
                    !slot.is_empty()
                        && slot.len() <= 32
                        && slot
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                })
                .map(str::to_owned),
            same_account: value["sameAccount"].as_bool() == Some(true),
            five_hour: window(&value["limits"]["five_hour"], now),
            weekly: window(&value["limits"]["seven_day"], now),
            context_tokens: value["context"]["tokens"]
                .as_u64()
                .filter(|tokens| *tokens <= 100_000_000),
            ..background(&value["background"], now)
                .map(|(background, background_overflow)| Self {
                    background,
                    background_overflow,
                    ..Default::default()
                })
                .unwrap_or_default()
        })
    }
}

/// Ask the selected Claude worker for this topic's status. Starts no session.
pub(super) async fn observe(
    config: &InteractionConfig,
    topic: i64,
    native: Option<&str>,
    workspace: &std::path::Path,
) -> ClaudeObservation {
    let Some(worker) = config.foreground(crate::interaction::ForegroundEngine::Claude) else {
        return ClaudeObservation::default();
    };
    let command = &worker.worker_command;
    // The Code Mode terminal worker is itself the selected mode.
    let fallback = ClaudeObservation {
        mode: command
            .iter()
            .any(|part| part.ends_with("code-mode-worker.py"))
            .then_some(ClaudeMode::CodeMode),
        ..Default::default()
    };
    let Some(index) = command
        .windows(2)
        .position(|args| args[0] == "--profile" && std::path::Path::new(&args[1]).is_absolute())
    else {
        return fallback;
    };
    if fallback.mode.is_some() || profile_bytes(&command[index + 1]).is_none() {
        return fallback;
    }
    let Some(workspace) = workspace.to_str().filter(|path| path.len() <= 4096) else {
        return fallback;
    };
    let request =
        json!({"topicId": topic.to_string(), "sessionId": native, "workspace": workspace});
    let mut child = tokio::process::Command::new(&command[0]);
    child
        .args(&command[1..index])
        .args(["--observe-status", &command[index + 1]])
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let observed = async {
        let mut child = child.spawn().ok()?;
        let mut stdin = child.stdin.take()?;
        let mut line = serde_json::to_vec(&request).ok()?;
        line.push(b'\n');
        stdin.write_all(&line).await.ok()?;
        drop(stdin);
        let output = child.wait_with_output().await.ok()?;
        (output.status.success() && output.stdout.len() <= 16 * 1024)
            .then(|| serde_json::from_slice::<Value>(&output.stdout).ok())
            .flatten()
    };
    match tokio::time::timeout(Duration::from_secs(12), observed).await {
        Ok(Some(value)) => {
            ClaudeObservation::parse(&value, chrono::Utc::now().timestamp()).unwrap_or(fallback)
        }
        _ => fallback,
    }
}

pub(super) struct ClaudeStatusView<'a> {
    pub title: String,
    pub observation: &'a ClaudeObservation,
    pub busy_seconds: Option<i64>,
    pub waiting: i64,
    pub cwd: &'a std::path::Path,
    pub native_session: Option<&'a str>,
    /// The model the latest reply actually came from.
    pub replied_model: Option<&'a str>,
    pub next_model: Option<&'a str>,
    pub next_effort: Option<&'a str>,
    pub next_selected: bool,
    pub five_hour: Option<UsageWindow>,
    pub weekly: Option<UsageWindow>,
    pub now: i64,
    /// The host timezone the reset times are shown in.
    pub timezone: chrono::FixedOffset,
}

/// A reading older than this shows when it was seen.
const FRESH_SECONDS: i64 = 300;

fn age(seconds: i64) -> String {
    match seconds {
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86_400),
    }
}

fn elapsed(seconds: i64) -> String {
    match seconds.max(0) {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s => format!("{}h {}m", s / 3600, s % 3600 / 60),
    }
}

/// The background work section: a count, then one line per item.
pub(super) fn background_lines(
    items: &[BackgroundItem],
    overflow: u64,
    now: i64,
    labels: &StatusLabels,
) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let total = items.len() as u64 + overflow;
    let mut text = format!(
        "- {}: `{}`",
        labels.background,
        labels
            .background_running
            .replace("{count}", &total.to_string())
    );
    for item in items {
        let kind = match item.kind {
            BackgroundKind::Agent => labels.background_agent,
            BackgroundKind::Shell => labels.background_shell,
        };
        text.push_str(&format!(
            "\n  - ⚙ {kind} · {}",
            escape_markdown_label(&item.description)
        ));
        if let Some(started) = item.started_at {
            text.push_str(" · ");
            text.push_str(&elapsed(now - started));
        }
    }
    if overflow > 0 {
        text.push_str("\n  - ");
        text.push_str(
            &labels
                .background_more
                .replace("{count}", &overflow.to_string()),
        );
    }
    Some(text)
}

fn tokens(count: u64) -> String {
    if count >= 1000 {
        format!("{:.1}k", count as f64 / 1000.0)
    } else {
        count.to_string()
    }
}

pub(super) fn format_claude_status(view: &ClaudeStatusView<'_>, labels: &StatusLabels) -> String {
    let observed = view.observation;
    let mut harness = labels.product.to_owned();
    if let Some(mode) = observed.mode {
        harness.push_str(" · ");
        harness.push_str(match mode {
            ClaudeMode::Sdk => labels.sdk,
            ClaudeMode::Console => labels.console,
            ClaudeMode::CodeMode => labels.code_mode,
        });
    }
    let state = match view.busy_seconds {
        Some(age) => format!("`{}` · {}m {}s", labels.busy, age / 60, age % 60),
        None => format!("`{}`", labels.idle),
    };
    let session = view
        .native_session
        .map(short_codex_thread_id)
        .unwrap_or_else(|| labels.fresh.to_owned());
    // A console runs its own selection; the SDK worker takes the topic's next-turn choice.
    let console = matches!(
        observed.mode,
        Some(ClaudeMode::Console | ClaudeMode::CodeMode)
    );
    let configured_model = if console {
        observed.model.as_deref().or(view.next_model)
    } else {
        view.next_model.or(observed.model.as_deref())
    };
    let effort = if console {
        observed.effort.as_deref().or(view.next_effort)
    } else {
        view.next_effort.or(observed.effort.as_deref())
    };
    let model = view.replied_model.or(configured_model);
    let mut text = format!(
        "**{}:** {}\n- {}: `{}`\n- {}: {}",
        labels.heading,
        escape_markdown_label(&view.title),
        labels.harness,
        harness,
        labels.state,
        state,
    );
    if view.waiting > 0 {
        text.push_str(&format!("\n- {}: `{}`", labels.waiting, view.waiting));
    }
    text.push_str(&format!(
        "\n- {}: `{}`\n- {}: `{}`\n- {}: `{}`\n- {}: `{}`",
        labels.cwd,
        view.cwd.display(),
        labels.session,
        session,
        labels.model,
        model.unwrap_or(labels.default),
        labels.reasoning,
        effort.unwrap_or(labels.default),
    ));
    if !console
        && view.next_selected
        && let Some(next) = view.next_model
    {
        let mut choice = next.to_owned();
        if let Some(effort) = view.next_effort {
            choice.push_str(" · ");
            choice.push_str(effort);
        }
        text.push_str(&format!(
            "\n- {}: `{choice}` ({})",
            labels.next_turn, labels.selected
        ));
    }
    if let Some(version) = observed.cli_version.as_deref() {
        text.push_str(&format!("\n- {}: `{version}`", labels.version));
    }
    if let Some(slot) = observed.slot.as_deref() {
        text.push_str(&format!("\n- {}: `{slot}`", labels.slot));
    }
    if let Some(count) = observed.context_tokens {
        text.push_str(&format!(
            "\n- {}: `{} {}`",
            labels.context,
            tokens(count),
            labels.tokens
        ));
    }
    if let Some(lines) = background_lines(
        &observed.background,
        observed.background_overflow,
        view.now,
        labels,
    ) {
        text.push('\n');
        text.push_str(&lines);
    }
    let now = chrono::DateTime::from_timestamp(view.now, 0)
        .unwrap_or_default()
        .with_timezone(&view.timezone);
    let windows = [
        (labels.five_hour, view.five_hour),
        (labels.weekly, view.weekly),
    ]
    .into_iter()
    .filter_map(|(name, window)| {
        let window = window?;
        let mut line = crate::limits::format_window_line(
            name,
            window.used_percent,
            Some(window.resets_at),
            now,
            labels.limits,
        )?;
        if let Some(seen) = window.observed_at
            && view.now - seen > FRESH_SECONDS
        {
            line.push_str(" · ");
            line.push_str(&labels.seen_ago.replace("{age}", &age(view.now - seen)));
        }
        Some(line)
    })
    .collect::<Vec<_>>();
    if !windows.is_empty() {
        text.push_str("\n\n");
        text.push_str(&windows.join("\n"));
        text.push('\n');
        text.push_str(&crate::limits::timezone_note(now, labels.limits));
    }
    text
}

/// The windows to show: the slot's provider-reported usage first, then the
/// worker's /usage reading when it belongs to the same account.
pub(super) fn usage_windows(
    observation: &ClaudeObservation,
    runtime: &Value,
    now: i64,
) -> (Option<UsageWindow>, Option<UsageWindow>) {
    let reading = |name: &str| {
        let available = runtime[format!("{name}_available_percent")]
            .as_f64()
            .filter(|n| (0.0..=100.0).contains(n))?;
        let resets_at = runtime[format!("{name}_resets_at")]
            .as_i64()
            .filter(|t| *t > now)?;
        Some(UsageWindow {
            used_percent: 100.0 - available,
            resets_at,
            observed_at: None,
        })
    };
    let fallback = observation.mode.is_none() || observation.same_account;
    (
        observation
            .five_hour
            .or_else(|| fallback.then(|| reading("session")).flatten()),
        observation
            .weekly
            .or_else(|| fallback.then(|| reading("weekly")).flatten()),
    )
}

impl super::App {
    /// The Claude topic's /status text, in the Codex /status layout.
    pub(super) async fn claude_topic_status(
        &self,
        profile: &InteractionConfig,
        key: crate::models::SessionKey,
        session: &crate::models::SessionRecord,
        chat: &crate::telegram::Chat,
        started: Option<&str>,
        waiting: i64,
    ) -> anyhow::Result<String> {
        let engine = crate::interaction::ForegroundEngine::Claude;
        let shared = &self.shared;
        let now = chrono::Utc::now().timestamp();
        let native = shared.store.latest_claude_native_session(session.id)?;
        let (observation, runtime, next) = tokio::join!(
            observe(profile, session.id, native.as_deref(), &session.cwd),
            super::execution_status::portable_runtime(shared, profile, engine),
            super::model_selection::next_turn(shared, key, session.id, engine),
        );
        let next = next?;
        let runtime = runtime.for_topic(Some(session.id));
        let replied = shared.store.last_native_model(session.id)?;
        let (five_hour, weekly) = usage_windows(&observation, &runtime, now);
        let busy_seconds = started
            .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok())
            .map(|started| (now - started.timestamp()).max(0));
        Ok(format_claude_status(
            &ClaudeStatusView {
                title: session_title_label(session, chat),
                observation: &observation,
                busy_seconds,
                waiting,
                cwd: &session.cwd,
                native_session: native.as_deref(),
                replied_model: replied.as_deref(),
                next_model: next.model.as_deref(),
                next_effort: next.effort.as_deref(),
                next_selected: next.model_selected || next.effort_selected,
                five_hour,
                weekly,
                now,
                timezone: *crate::limits::host_now().offset(),
            },
            status_labels(shared.config.telegram.human_request_language),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;
    const NATIVE: &str = "627b6f7e-50a1-46ad-90d2-684c5faf97c3";

    fn fixture(mode: &str) -> Value {
        // The worker's --observe-status output for each mode (see status.test.mjs).
        match mode {
            "sdk" => json!({"mode":"sdk","model":"opus","effort":"high","cliVersion":"2.1.140",
                "sameAccount":false,"slot":"ai002","context":{"tokens":52_310},
                "limits":{"five_hour":{"usedPercent":38,"resetsAt":NOW + 3600},
                          "seven_day":{"usedPercent":81,"resetsAt":NOW + 86_400}}}),
            "console" => json!({"mode":"console","model":"claude-opus-5-5","effort":"xhigh",
                "cliVersion":"2.1.142","sameAccount":true,"context":{"tokens":90_100}}),
            _ => json!({"mode":"code_mode","model":"claude-opus-5-5","effort":"medium",
                "cliVersion":"2.1.142","sameAccount":false,"slot":"ai003","context":{"tokens":640},
                "limits":{"five_hour":{"usedPercent":23,"resetsAt":NOW + 7200,"observedAt":NOW - 60},
                          "seven_day":{"usedPercent":64,"resetsAt":NOW + 259_200,"observedAt":NOW - 1500}}}),
        }
    }

    fn render(observation: &ClaudeObservation, runtime: &Value, busy: Option<i64>) -> String {
        let (five_hour, weekly) = usage_windows(observation, runtime, NOW);
        format_claude_status(
            &ClaudeStatusView {
                title: "Pool_work".into(),
                observation,
                busy_seconds: busy,
                waiting: 2,
                cwd: std::path::Path::new("/srv/work"),
                native_session: Some(NATIVE),
                replied_model: Some("claude-opus-5-5"),
                next_model: Some("sonnet"),
                next_effort: Some("medium"),
                next_selected: true,
                five_hour,
                weekly,
                now: NOW,
                timezone: chrono::FixedOffset::west_opt(3 * 3600).unwrap(),
            },
            &STATUS_EN,
        )
    }

    fn runtime() -> Value {
        json!({"session_available_percent": 70.0, "session_resets_at": NOW + 600,
               "weekly_available_percent": 55.0, "weekly_resets_at": NOW + 7200})
    }

    #[test]
    fn sdk_status_shows_slot_windows_context_and_selection_in_codex_layout() {
        let observation = ClaudeObservation::parse(&fixture("sdk"), NOW).unwrap();
        let text = render(&observation, &runtime(), Some(125));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "**Current Telegram session:** Pool\\_work");
        assert_eq!(lines[1], "- harness: `Claude Code · Agent SDK`");
        assert_eq!(lines[2], "- state: `busy` · 2m 5s");
        assert_eq!(lines[3], "- messages waiting: `2`");
        assert_eq!(lines[4], "- cwd: `/srv/work`");
        assert_eq!(lines[5], "- claude session: `627b6f7e…5faf97c3`");
        assert_eq!(lines[6], "- model: `claude-opus-5-5`");
        assert_eq!(lines[7], "- reasoning: `medium`");
        assert_eq!(
            lines[8],
            "- next turn: `sonnet · medium` (selected in this topic)"
        );
        assert_eq!(lines[9], "- claude code: `2.1.140`");
        assert_eq!(lines[10], "- account slot: `ai002`");
        assert_eq!(lines[11], "- context: `52.3k tokens`");
        assert_eq!(lines[12], "");
        // The slot's provider-reported windows win over another account's /usage.
        assert!(
            lines[13].starts_with("🕔 5h") && lines[13].contains(" 62%"),
            "{}",
            lines[13]
        );
        assert!(
            lines[14].starts_with("📅 7d") && lines[14].contains(" 19%"),
            "{}",
            lines[14]
        );
        assert!(!text.contains('@'));
    }

    #[test]
    fn console_status_reports_its_own_selection_and_same_account_usage() {
        let observation = ClaudeObservation::parse(&fixture("console"), NOW).unwrap();
        let text = render(&observation, &runtime(), None);
        assert!(text.contains("- harness: `Claude Code · persistent console`"));
        assert!(text.contains("- state: `idle`"));
        assert!(text.contains("- reasoning: `xhigh`"));
        assert!(text.contains("- claude code: `2.1.142`"));
        assert!(text.contains("- context: `90.1k tokens`"));
        assert!(!text.contains("account slot"));
        assert!(!text.contains("next turn"));
        assert!(text.contains(" 70%") && text.contains(" 55%"), "{text}");
    }

    #[test]
    fn code_mode_status_shows_its_slot_and_status_line_windows_with_their_age() {
        let observation = ClaudeObservation::parse(&fixture("code_mode"), NOW).unwrap();
        let text = render(&observation, &runtime(), None);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[1], "- harness: `Claude Code · Code Mode`");
        assert!(text.contains("- account slot: `ai003`"), "{text}");
        // The console's own account windows, not the SDK account's /usage reading,
        // with explicit reset times in the host timezone, named once.
        let block = &lines[lines.len() - 3..];
        assert_eq!(
            block,
            [
                "🕔 5h ██████░░  77% left · resets 07:00 (in 2h 0m)",
                "📅 7d ███░░░░░  36% left · resets Mon 18.01 05:00 (in 3d 0h) · last seen 25m ago",
                "Times in UTC-03:00",
            ],
            "{text}"
        );
    }

    #[test]
    fn code_mode_status_omits_another_accounts_usage_when_its_own_is_unknown() {
        let mut value = fixture("code_mode");
        value.as_object_mut().unwrap().remove("limits");
        let observation = ClaudeObservation::parse(&value, NOW).unwrap();
        let text = render(&observation, &runtime(), None);
        assert!(
            text.contains("- harness: `Claude Code · Code Mode`"),
            "{text}"
        );
        assert!(text.contains("- reasoning: `medium`"));
        assert!(text.contains("- context: `640 tokens`"));
        assert!(!text.contains("🕔") && !text.contains("📅"), "{text}");
    }

    #[test]
    fn observation_rejects_unknown_modes_stale_windows_and_unsafe_labels() {
        assert!(ClaudeObservation::parse(&json!({"mode":"other"}), NOW).is_none());
        let observation = ClaudeObservation::parse(
            &json!({"mode":"sdk","slot":"Slot A","model":"a b",
                "limits":{"five_hour":{"usedPercent":10,"resetsAt":NOW - 1}}}),
            NOW,
        )
        .unwrap();
        assert_eq!(observation.slot, None);
        assert_eq!(observation.model, None);
        assert_eq!(observation.five_hour, None);
    }

    #[test]
    fn console_status_lists_running_background_work_with_its_age_and_overflow() {
        let mut value = fixture("code_mode");
        value["background"] = json!({"overflow": 2, "items": [
            {"kind":"agent","description":"Review the *parser*","startedAt":NOW - 754},
            {"kind":"shell","description":"Build the workspace","startedAt":NOW - 42},
            {"kind":"agent","description":"Undated"}]});
        let observation = ClaudeObservation::parse(&value, NOW).unwrap();
        assert_eq!(observation.background.len(), 3);
        let text = render(&observation, &runtime(), None);
        let lines: Vec<&str> = text.lines().collect();
        let start = lines
            .iter()
            .position(|line| line.starts_with("- background work"))
            .unwrap();
        assert_eq!(
            &lines[start..start + 5],
            [
                "- background work: `5 running`",
                "  - ⚙ agent · Review the \\*parser\\* · 12m",
                "  - ⚙ command · Build the workspace · 42s",
                "  - ⚙ agent · Undated",
                "  - +2 more",
            ],
            "{text}"
        );
        // Context still precedes it, and the usage windows follow it.
        assert!(lines[start - 1].starts_with("- context:"), "{text}");
        assert_eq!(lines[start + 5], "");
    }

    #[test]
    fn background_work_is_omitted_when_none_runs_or_the_list_is_malformed() {
        let mut value = fixture("console");
        value["background"] = json!({"overflow": 0, "items": []});
        let text = render(
            &ClaudeObservation::parse(&value, NOW).unwrap(),
            &runtime(),
            None,
        );
        assert!(!text.contains("background"), "{text}");
        for items in [
            json!([{"kind":"other","description":"x"}]),
            json!([{"kind":"agent","description":"two\nlines"}]),
            json!([{"kind":"agent","description":"x".repeat(81)}]),
            json!(
                (0..11)
                    .map(|n| json!({"kind":"agent","description":format!("t{n}")}))
                    .collect::<Vec<_>>()
            ),
        ] {
            value["background"] = json!({"overflow": 0, "items": items});
            let observation = ClaudeObservation::parse(&value, NOW).unwrap();
            assert!(observation.background.is_empty(), "{items}");
            assert_eq!(observation.model.as_deref(), Some("claude-opus-5-5"));
        }
    }

    #[test]
    fn status_and_background_work_follow_the_selected_language() {
        let mut value = fixture("code_mode");
        value["background"] = json!({"overflow": 1, "items": [
            {"kind":"shell","description":"Compilar el proyecto","startedAt":NOW - 125}]});
        let observation = ClaudeObservation::parse(&value, NOW).unwrap();
        let (five_hour, weekly) = usage_windows(&observation, &runtime(), NOW);
        let view = ClaudeStatusView {
            title: "Trabajo".into(),
            observation: &observation,
            busy_seconds: None,
            waiting: 0,
            cwd: std::path::Path::new("/srv/work"),
            native_session: Some(NATIVE),
            replied_model: None,
            next_model: None,
            next_effort: None,
            next_selected: false,
            five_hour,
            weekly,
            now: NOW,
            timezone: chrono::FixedOffset::west_opt(3 * 3600).unwrap(),
        };
        let spanish = format_claude_status(
            &view,
            status_labels(crate::config::HumanRequestLanguage::Es),
        );
        assert!(
            spanish.starts_with("**Sesión de Telegram actual:** Trabajo"),
            "{spanish}"
        );
        assert!(spanish.contains("- estado: `libre`"), "{spanish}");
        assert!(
            spanish.contains("- trabajo en segundo plano: `2 en curso`\n  - ⚙ comando · Compilar el proyecto · 2m\n  - +1 más"),
            "{spanish}"
        );
        assert!(
            spanish.contains("disponible") && spanish.contains("Horarios en"),
            "{spanish}"
        );
        assert!(
            !spanish.contains("background") && !spanish.contains(" left"),
            "{spanish}"
        );
        let english = format_claude_status(
            &view,
            status_labels(crate::config::HumanRequestLanguage::En),
        );
        assert!(
            english.contains("- background work: `2 running`"),
            "{english}"
        );
    }

    #[test]
    fn unavailable_observation_keeps_the_known_topic_status() {
        let observation = ClaudeObservation::default();
        let text = render(&observation, &runtime(), None);
        assert!(text.contains("- harness: `Claude Code`\n"));
        assert!(text.contains("- model: `claude-opus-5-5`"));
        assert!(text.contains(" 70%"));
    }
}
