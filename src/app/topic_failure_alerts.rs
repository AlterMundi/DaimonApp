//! Tell the daimon's own general (integrating) conversation when one of its
//! topics cannot start its console or keeps failing (#Refactor, 2026-12-09:
//! every turn failed at console start for almost three hours, the human
//! noticed first and had to ask another daimon to unblock it).
//!
//! One attributed Gateway delivery per episode stage (open, then resolved)
//! goes through the general delivery journal of a Claude-served general, the
//! same journal heartbeat returns use, but without waiting for the heartbeat
//! producer. It is never sent to the human: the topic notice and the Alerts
//! incident of the turn-failure guard are unchanged. Nothing is retried,
//! resent or started in the failing topic.
use super::*;
use crate::store::{TopicAlertStage, TopicFailureAlert};
use std::sync::LazyLock;

/// The general delivery kind of these alerts.
pub(crate) const KIND: &str = "topic_failure_alert";
const SCREEN_LINES: usize = 24;
const SCREEN_LINE_CHARS: usize = 200;
const SCREEN_BYTES: usize = 2048;
const FILE_BYTES: u64 = 64 * 1024;
/// Console evidence older than the episode's first failure (with this slack)
/// belongs to an earlier episode and is not shown.
const FRESH_SLACK_SECONDS: i64 = 300;

/// A resumed Claude console session that the pool could not place on the slot
/// of the login that started it, so Claude Code's account-owner dialog would
/// (or did) hold it. Nothing is ever chosen in that dialog.
const OWNER_DIALOG: &str = "console_account_owner_dialog";
/// What is true of that failure and what can be done about it.
const OWNER_DIALOG_EXIT: &str = "\nThis session was started by a Claude login other than the one of \
its current pool slot. The pool runs such a session on its owner's slot, and waits for that slot's \
reset when it is limited; it failed here because it could not: the owner's login is in no pool slot \
(pool journal: owner_outside_pool), or the owner or a slot's login could not be read and the pin was \
kept (owner_unknown). Exits: `/new` in that topic starts a fresh native session there at once; or add \
the owner's login to the pool (or repair the unreadable record), after which the next turn moves the \
session to its owner's slot by itself.";

/// Whether a general delivery id carries one of these alerts.
pub(super) fn delivery(id: &str) -> bool {
    [KIND, super::identity_alerts::KIND].iter().any(|kind| {
        id.strip_prefix(kind)
            .is_some_and(|rest| rest.starts_with(':'))
    })
}

pub(super) async fn run(app: &App, human: i64) -> Result<()> {
    run_in(app, human, console_state_root().as_deref()).await
}

/// One pass with the Claude consoles' owner-local state under `consoles`.
pub(super) async fn run_in(
    app: &App,
    human: i64,
    consoles: Option<&std::path::Path>,
) -> Result<()> {
    let cfg = super::routing::profile(&app.shared)?;
    if cfg.human_id != human || super::general::claude(&app.shared, cfg.entry()).is_none() {
        return Ok(());
    }
    let store = &app.shared.store;
    let general = store.get_session(cfg.entry())?.map(|session| session.id);
    for alert in store.topic_failure_alerts_prepare(human, general, Utc::now().timestamp())? {
        if app.shared.shutdown.is_cancelled() {
            return Ok(());
        }
        let body = match &alert.body {
            Some(body) => body.clone(),
            None => {
                let evidence = consoles
                    .filter(|_| alert.stage == TopicAlertStage::Open)
                    .map(|root| {
                        ConsoleEvidence::read(
                            &root.join(alert.session.to_string()),
                            alert.first_failed_at,
                        )
                    })
                    .unwrap_or_default();
                store.topic_failure_alert_body(
                    &alert.incident,
                    alert.stage,
                    &packet(&alert, &evidence),
                )?
            }
        };
        let source = format!("{}:{}", alert.incident, alert.stage.name());
        match super::general::deliver_alert(app, human, cfg.entry(), KIND, &source, &body).await {
            Ok(true) => store.topic_failure_alert_done(&alert.incident, alert.stage)?,
            Ok(false) => {}
            Err(_) => tracing::warn!("A topic failure alert to the general remains pending"),
        }
    }
    Ok(())
}

/// The Claude consoles' owner-local state (one directory per Gateway
/// session), as the console worker keeps it.
fn console_state_root() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .map(|home| std::path::PathBuf::from(home).join(".local/state/dm-claude-console"))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct ConsoleEvidence {
    /// The fault class and source line of the last console start failure.
    pub startup: Option<String>,
    /// Which screen was kept, when (UNIX seconds), and its redacted excerpt.
    pub screen: Option<(&'static str, i64, String)>,
}

impl ConsoleEvidence {
    pub(super) fn read(dir: &std::path::Path, first_failed_at: i64) -> Self {
        let fresh = first_failed_at - FRESH_SLACK_SECONDS;
        let startup = bounded(&dir.join("startup-failure.json"))
            .and_then(|(_, raw)| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .filter(|doc| doc["at"].as_i64().is_some_and(|at| at >= fresh))
            .map(|doc| {
                let plain = |v: &serde_json::Value| {
                    v.as_str()
                        .unwrap_or("unknown")
                        .chars()
                        .filter(|c| c.is_ascii_alphanumeric() || "_.:-".contains(*c))
                        .take(64)
                        .collect::<String>()
                };
                format!("{} at {}", plain(&doc["error"]), plain(&doc["where"]))
            });
        let screen = [
            ("last console screen", "last-screen.txt"),
            ("last blocking dialog", "blocked-dialog.txt"),
        ]
        .into_iter()
        .filter_map(|(label, name)| {
            bounded(&dir.join(name))
                .filter(|(at, _)| *at >= fresh)
                .map(|(at, raw)| (label, at, redact_screen(&raw)))
        })
        .filter(|(_, _, excerpt)| !excerpt.is_empty())
        .max_by_key(|(_, at, _)| *at);
        Self { startup, screen }
    }
}

/// An owner-local regular file (never a link), bounded, with its mtime.
fn bounded(path: &std::path::Path) -> Option<(i64, String)> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let at = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let mut bytes = Vec::new();
    file.take(FILE_BYTES).read_to_end(&mut bytes).ok()?;
    Some((at, String::from_utf8_lossy(&bytes).into_owned()))
}

static ANSI: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap());
static SECRET_ASSIGNMENT: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)\b(bearer|token|secret|password|passwd|api[_-]?key|authorization|cookie)\b(\s*[:=]\s*|\s+)\S+",
    )
    .unwrap()
});
static PROVIDER_KEY: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\b(sk|pk|ghp|gho|xox[abp])[-_][A-Za-z0-9_-]{8,}").unwrap()
});
static EMAIL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,}").unwrap()
});
static UUID: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b",
    )
    .unwrap()
});
static PATH: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r#"(^|[\s"'(=:,\[])(~?/[^\s"'),\]]+)"#).unwrap());
static LONG_TOKEN: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[A-Za-z0-9+/_=-]{32,}").unwrap());

/// A console screen reduced to its last lines, without escape sequences,
/// secrets, addresses, identifiers or private paths.
pub(super) fn redact_screen(screen: &str) -> String {
    let screen = ANSI.replace_all(screen, "");
    let screen: String = screen
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .collect();
    let screen = SECRET_ASSIGNMENT.replace_all(&screen, "$1=<redacted>");
    let screen = PROVIDER_KEY.replace_all(&screen, "<redacted>");
    let screen = EMAIL.replace_all(&screen, "<email>");
    let screen = UUID.replace_all(&screen, "<id>");
    let screen = PATH.replace_all(&screen, "${1}<path>");
    let screen = LONG_TOKEN.replace_all(&screen, "<redacted>");
    let lines: Vec<String> = screen
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.chars().take(SCREEN_LINE_CHARS).collect())
        .collect();
    let mut kept = std::collections::VecDeque::new();
    let mut bytes = 0;
    for line in lines.iter().rev().take(SCREEN_LINES) {
        if bytes + line.len() + 1 > SCREEN_BYTES {
            break;
        }
        bytes += line.len() + 1;
        kept.push_front(line.as_str());
    }
    kept.into_iter().collect::<Vec<_>>().join("\n")
}

fn utc(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .map(|t| t.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| "unknown time".into())
}

/// The attributed packet the general receives. It is operational context for
/// the daimon, never human speech, and carries no message text of the topic.
pub(super) fn packet(alert: &TopicFailureAlert, evidence: &ConsoleEvidence) -> String {
    let title: String = alert
        .title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or("untitled")
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    let topic = format!(
        "\"{title}\" (Gateway session {}, thread {})",
        alert.session, alert.thread_id
    );
    let head = format!(
        "[Gateway topic alert · {incident} · {stage}]\nAttribution: the Gateway's supervision of this \
daimon's own topics. This is operational context for you in your general conversation, not human \
speech; it was not sent to the human.",
        incident = alert.incident,
        stage = alert.stage.name(),
    );
    match alert.stage {
        TopicAlertStage::Resolved => format!(
            "{head}\n\nTopic {topic} completed a turn again; the episode of {failures} failed turns \
(the latest at {last}) has ended. No action is needed for it. If you were repairing it, close that \
work; otherwise answer with at most one short line.",
            failures = alert.failures,
            last = utc(alert.last_failed_at),
        ),
        TopicAlertStage::Open => {
            let mut out = format!(
                "{head}\n\nTopic {topic}: {failures} turns in a row failed there between {first} and \
{last}, none completed. Failure reason: {reason}{blocked}.",
                failures = alert.failures,
                first = utc(alert.first_failed_at),
                last = utc(alert.last_failed_at),
                reason = alert.reason,
                blocked = if crate::store::topic_console_blocked(&alert.reason) {
                    " (its console could not start or a dialog held it)"
                } else {
                    ""
                },
            );
            if alert.reason == OWNER_DIALOG {
                out.push_str(OWNER_DIALOG_EXIT);
            }
            if let Some(startup) = &evidence.startup {
                out.push_str(&format!("\nConsole start failure: {startup}."));
            }
            match &evidence.screen {
                Some((label, at, excerpt)) => out.push_str(&format!(
                    "\n\nThe {label} ({at}), redacted:\n```\n{excerpt}\n```",
                    at = utc(*at)
                )),
                None => out.push_str("\nNo console screen of this episode was retained."),
            }
            out.push_str(
                "\n\nThe human's messages in that topic are retained and are delivered when it answers \
again; do not resend them. Diagnose and repair the topic's console through its supported controls. \
Keep your answer here short: what you found and did. Tell the human only if their own action is \
needed. You will get one more notice when a turn there completes again.",
            );
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(stage: TopicAlertStage) -> TopicFailureAlert {
        TopicFailureAlert {
            incident: "topic-failures-41-9001".into(),
            stage,
            session: 41,
            chat_id: 100,
            thread_id: 7,
            title: Some("Fixture topic".into()),
            reason: "console_unit_start_failed".into(),
            failures: 2,
            first_failed_at: 1_796_858_535,
            last_failed_at: 1_796_858_685,
            body: None,
        }
    }

    #[test]
    fn redaction_keeps_the_failure_and_drops_private_detail() {
        let screen = "\x1b[2mThis session was started in Code Mode (experimental), but \
CLAUDE_CODE_EXPERIMENTAL_CODE_MODE in your shell turns Code Mode off, so it can't be resumed.\x1b[0m
To resume it, run:
  CLAUDE_CODE_EXPERIMENTAL_CODE_MODE=1 claude --resume 0f0e0d0c-0b0a-4909-8807-060504030201
Working in /home/fixture/projects/secret-client/repo and ~/.config/app/settings.json
token=abcdefghijklmnop api_key: XYZ123 owner fixture@example.org
sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUV
deadbeefdeadbeefdeadbeefdeadbeefdeadbeef
CLAUDE_EXITED=1
";
        let excerpt = redact_screen(screen);
        assert!(excerpt.contains("can't be resumed"), "{excerpt}");
        assert!(excerpt.ends_with("CLAUDE_EXITED=1"), "{excerpt}");
        assert!(excerpt.contains("--resume <id>"), "{excerpt}");
        assert!(
            excerpt.contains("Working in <path> and <path>"),
            "{excerpt}"
        );
        for private in [
            "\x1b",
            "0f0e0d0c",
            "/home/fixture",
            "secret-client",
            ".config",
            "abcdefghijklmnop",
            "XYZ123",
            "fixture@example.org",
            "ABCDEFGHIJKLMNOP",
            "deadbeefdeadbeef",
        ] {
            assert!(!excerpt.contains(private), "{private} in {excerpt}");
        }
        let long = (0..200)
            .map(|i| format!("line {i} {}", "x".repeat(300)))
            .collect::<Vec<_>>()
            .join("\n");
        let excerpt = redact_screen(&long);
        assert!(excerpt.len() <= SCREEN_BYTES);
        assert!(excerpt.lines().count() <= SCREEN_LINES);
        assert!(excerpt.lines().last().unwrap().starts_with("line 199 "));
    }

    #[test]
    fn evidence_is_only_that_of_the_episode() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now().timestamp();
        std::fs::write(
            dir.path().join("startup-failure.json"),
            format!(r#"{{"at": {now}, "error": "ValueError", "where": "console-worker.py:564"}}"#),
        )
        .unwrap();
        std::fs::write(
            dir.path().join("last-screen.txt"),
            "Console gone\nCLAUDE_EXITED=1\n",
        )
        .unwrap();
        let evidence = ConsoleEvidence::read(dir.path(), now - 60);
        assert_eq!(
            evidence.startup.as_deref(),
            Some("ValueError at console-worker.py:564")
        );
        let (label, _, excerpt) = evidence.screen.clone().unwrap();
        assert_eq!(label, "last console screen");
        assert_eq!(excerpt, "Console gone\nCLAUDE_EXITED=1");
        // Files older than the episode are an earlier episode's evidence.
        let later = ConsoleEvidence::read(dir.path(), now + 2 * FRESH_SLACK_SECONDS);
        assert_eq!(later, ConsoleEvidence::default());
        // A link is never followed.
        #[cfg(unix)]
        {
            let other = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(
                dir.path().join("last-screen.txt"),
                other.path().join("last-screen.txt"),
            )
            .unwrap();
            assert_eq!(ConsoleEvidence::read(other.path(), now - 60).screen, None);
        }
    }

    #[test]
    fn packets_name_topic_reason_and_screen_and_are_bounded() {
        let evidence = ConsoleEvidence {
            startup: Some("ValueError at console-worker.py:564".into()),
            screen: Some((
                "last console screen",
                1_796_858_690,
                "CLAUDE_EXITED=1".into(),
            )),
        };
        let open = packet(&alert(TopicAlertStage::Open), &evidence);
        for expected in [
            "[Gateway topic alert · topic-failures-41-9001 · open]",
            "\"Fixture topic\" (Gateway session 41, thread 7)",
            "2 turns in a row failed",
            "console_unit_start_failed (its console could not start",
            "ValueError at console-worker.py:564",
            "CLAUDE_EXITED=1",
            "not sent to the human",
            "do not resend them",
        ] {
            assert!(open.contains(expected), "{expected} missing: {open}");
        }
        assert!(open.len() <= 16 * 1024, "Within the general delivery bound");
        let resolved = packet(
            &alert(TopicAlertStage::Resolved),
            &ConsoleEvidence::default(),
        );
        assert!(resolved.contains("completed a turn again"));
        assert!(!resolved.contains("CLAUDE_EXITED"));
        let bare = packet(&alert(TopicAlertStage::Open), &ConsoleEvidence::default());
        assert!(bare.contains("No console screen of this episode was retained."));
        assert!(!bare.contains("owner_outside_pool"));
        let mut owner = alert(TopicAlertStage::Open);
        owner.reason = OWNER_DIALOG.into();
        let owner = packet(&owner, &ConsoleEvidence::default());
        for expected in [
            "Failure reason: console_account_owner_dialog (its console could not start or a dialog held it)",
            "the owner's login is in no pool slot",
            "`/new` in that topic starts a fresh native session there at once",
            "the next turn moves the session to its owner's slot by itself",
        ] {
            assert!(owner.contains(expected), "{expected} missing: {owner}");
        }
        assert!(delivery(
            "topic_failure_alert:topic-failures-41-9001:open@1"
        ));
        assert!(!delivery("goal:topic_failure_alert@1"));
    }
}
