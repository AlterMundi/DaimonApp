//! The messages of Claude Code, and the transcript it keeps of each session.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use daimon_adapter_kit::End;
use daimon_core::model::EarlyStop;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A tool's hook ended the turn (`continue: false`, as a loop guard does):
/// no Stop hook and no last word follow, and the session can go on (#1665).
pub fn hook_stopped() -> End {
    End::Incomplete(EarlyStop {
        reason: "hook_stopped".into(),
        can_continue: true,
        ..EarlyStop::default()
    })
}

/// The text of a message's content (a string or text blocks).
pub fn text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b["type"] == "text")
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

/// The ids of a message's tool calls (`tool_use`, `id`) or of the calls its
/// results answer (`tool_result`, `tool_use_id`).
pub fn tools(content: &Value, kind: &str, id: &str) -> Vec<String> {
    let blocks = content.as_array().map_or(&[][..], Vec::as_slice);
    blocks
        .iter()
        .filter(|b| b["type"] == kind)
        .filter_map(|b| b[id].as_str().map(str::to_string))
        .collect()
}

/// The transcript Claude Code keeps of a session, in its configuration
/// directory: it resumes no session without one, and begins none that has one.
/// Where that directory is not known, Claude Code itself refuses to begin one
/// that has one.
pub fn find(env: &[(String, String)], native: &str) -> Result<Option<String>, String> {
    let of = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v);
    let home = of("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    let home = home.or_else(|| Some(Path::new(of("HOME")?).join(".claude")));
    let look = |projects: &Path| {
        for project in projects.read_dir()? {
            let project = project?.path();
            let path = project.join(format!("{native}.jsonl"));
            if project.is_dir() && path.try_exists()? {
                return Ok(Some(path.display().to_string()));
            }
        }
        Ok(None)
    };
    home.map_or(Ok(None), |h| look(&h.join("projects")))
        .or_else(|e: std::io::Error| match e.kind() {
            ErrorKind::NotFound => Ok(None),
            _ => Err(format!("the record of the session: {e}")),
        })
}

/// Makes the arguments for a new session those that resume it.
pub fn resume(args: &mut [String]) {
    if let Some(a) = args.iter_mut().find(|a| *a == "--session-id") {
        *a = "--resume".into();
    }
}

/// A prompt that was refused before any work, which Claude keeps in its
/// history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    /// Its identity, or the whole text of one that a Stop hook gave.
    pub id: String,
    pub text: String,
    /// The originals it had: none of a goal's step.
    pub of: Vec<String>,
}

impl Refused {
    /// Whether it may be given again with these originals.
    pub fn comes_with(&self, giving: &[String]) -> bool {
        self.of.iter().all(|o| giving.contains(o)) && self.of.is_empty() == giving.is_empty()
    }

    /// Whether all that it said is in this prompt.
    pub fn is_in(&self, prompt: &str) -> bool {
        let mut there = said(prompt);
        said(&self.text)
            .iter()
            .all(|line| match there.iter().position(|l| l == line) {
                Some(at) => {
                    there.swap_remove(at);
                    true
                }
                None => false,
            })
    }
}

/// The lines of a prompt, but for when it was given and how a Stop hook's
/// begins in the history.
fn said(prompt: &str) -> Vec<&str> {
    let lines = prompt.lines().map(str::trim);
    lines
        .filter(|l| !l.is_empty() && *l != "Stop hook feedback:")
        .map(|l| {
            let now = l.strip_prefix("[Now: ").and_then(|l| l.split_once(". "));
            now.map_or(l, |(_, rest)| rest)
        })
        .collect()
}

/// A history that holds nothing but refused prompts and is kept under a name
/// that nobody takes for a session, so that the session can begin again: where
/// it was and where it is.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Aside {
    pub history: String,
    pub kept: String,
}

impl Aside {
    pub fn of(history: &str) -> Self {
        Self {
            history: history.into(),
            kept: format!("{history}.refused-{}", crate::new_id()),
        }
    }

    /// Sets it aside. False where it could not.
    pub fn put(&self) -> bool {
        std::fs::rename(&self.history, &self.kept)
            .inspect_err(|e| eprintln!("the refused prompts stay in the history: {e}"))
            .is_ok()
    }

    /// Gives it its name again, unless the session has a prompt there since,
    /// which said all that this one has. False where it could not.
    pub fn back(&self) -> bool {
        if !prompts(&self.history).is_empty() {
            self.gone_into(&self.history);
            return true;
        }
        std::fs::rename(&self.kept, &self.history)
            .inspect_err(|e| eprintln!("the history that was set aside stays there: {e}"))
            .is_ok()
    }

    /// Removes it where that history has every prompt of it, whole.
    pub fn gone_into(&self, history: &str) {
        let there = prompts(history);
        let mine = prompts(&self.kept);
        let has = |(said, pictures): &(Refused, usize)| {
            let mut there = there.iter();
            there.any(|(t, shown)| said.is_in(&t.text) && shown >= pictures)
        };
        if !mine.is_empty() && mine.iter().all(has) {
            let _ = std::fs::remove_file(&self.kept);
        }
    }
}

/// The prompts of a history, each with how many pictures it has.
fn prompts(history: &str) -> Vec<(Refused, usize)> {
    let rows = std::fs::read_to_string(history).unwrap_or_default();
    let rows = rows
        .lines()
        .filter_map(|row| serde_json::from_str::<Value>(row).ok());
    rows.filter(|row| row["type"] == "user" && row["turnCompanion"] != true)
        .map(|row| {
            let content = &row["message"]["content"];
            let blocks = content.as_array().into_iter().flatten();
            let prompt = Refused {
                id: String::new(),
                text: text(content),
                of: Vec::new(),
            };
            (prompt, blocks.filter(|b| b["type"] == "image").count())
        })
        .collect()
}

/// What came before the prompts that were refused.
#[derive(Debug, PartialEq, Eq)]
pub enum Before {
    /// The entry with this id: Claude can go on from it.
    Entry(String),
    /// They opened the session.
    Nothing,
}

/// Where a session goes on from, so that a prompt which was `refused` before
/// any work and is given again is not read twice. `refused` has the identity
/// of each, or the whole text of one that a Stop hook gave. None where the
/// history does not end in one of them, but for what Claude writes with each
/// prompt anew: anything else that came after it stays, and it with that.
pub fn before(history: &Path, refused: &[String]) -> Option<Before> {
    let history = std::fs::read_to_string(history).ok()?;
    let rows = || {
        let rows = history.lines().rev();
        rows.filter_map(|row| serde_json::from_str::<Value>(row).ok())
    };
    let (mut next, mut found) = (None, None);
    for row in rows() {
        let Some(id) = row["uuid"].as_str() else {
            continue;
        };
        if row["isSidechain"] == true || next.as_deref().is_some_and(|n| n != id) {
            continue; // a subagent's, or of a branch that was left
        }
        let said = row["message"]["content"].as_str();
        let parent = row["parentUuid"].as_str().map(String::from);
        if refused.iter().any(|r| r == id || Some(r.as_str()) == said) {
            found = Some(parent.clone());
        } else if !comes_anew(&row) {
            break;
        }
        next = parent;
        if next.is_none() {
            break;
        }
    }
    match found? {
        Some(id) => Some(Before::Entry(id)),
        // Nothing of a session that was ever served is set aside.
        None => rows()
            .all(|row| row["type"] != "assistant" || row["isApiErrorMessage"] == true)
            .then_some(Before::Nothing),
    }
}

/// Whether Claude (seen with 2.1.354 and 2.1.358) writes this entry again with
/// the next prompt, or it says only that the prompt was refused. What is not
/// known here is kept.
fn comes_anew(row: &Value) -> bool {
    match row["type"].as_str() {
        Some("assistant") => row["isApiErrorMessage"] == true,
        Some("system") => ["api_error", "stop_hook_summary"]
            .iter()
            .any(|s| row["subtype"] == *s),
        Some("user") => row["turnCompanion"] == true, // where a picture of it came from
        Some("attachment") => [
            "agent_listing_delta",
            "date",
            "deferred_tools_delta",
            "environment",
            "hook_additional_context",
            "hook_blocking_error",
            "hook_success",
            "mcp_instructions_delta",
            "model",
            "prompt_snapshot",
            "remote_session_change",
            "session_context",
            "skill_listing",
        ]
        .iter()
        .any(|kind| row["attachment"]["type"] == *kind),
        _ => false,
    }
}

/// Moves a transcript into the project directory of another workspace
/// (Claude Code keys sessions by working directory). Returns the new path.
pub fn relocate(path: &str, workspace: &str) -> Option<String> {
    let old = std::path::Path::new(path);
    let projects = old.parent()?.parent()?;
    let mangled: String = workspace
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let dir = projects.join(mangled);
    std::fs::create_dir_all(&dir).ok()?;
    let new = dir.join(old.file_name()?);
    std::fs::rename(old, &new).ok()?;
    Some(new.display().to_string())
}

/// How many stopped subagents a prompt names, and how much of the end of the
/// history of each is read.
const MAX_STOPPED: usize = 8;
const TAIL: u64 = 1024 * 1024;

/// The subagents of the session with this transcript whose last reply was a
/// quota refusal, newest first, as the old engine told them after a cut:
/// their work goes on from where it was, by a message to each.
pub fn after_quota(transcript: &Path) -> String {
    let folder = transcript.with_extension("").join("subagents");
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut agents: Vec<_> = files
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|f| {
            let name = f.file_name().into_string().ok()?;
            let id = name.strip_prefix("agent-")?.strip_suffix(".jsonl")?;
            let plain = |b: u8| b.is_ascii_digit() || b.is_ascii_lowercase();
            let named = (6..=64).contains(&id.len()) && id.bytes().all(plain);
            named.then(|| {
                (
                    f.metadata().and_then(|m| m.modified()).ok(),
                    id.to_string(),
                    f.path(),
                )
            })
        })
        .collect();
    agents.sort_by_key(|(changed, ..)| std::cmp::Reverse(*changed));
    let stopped = agents
        .into_iter()
        .filter(|(.., path)| refused_for_quota(path) == Some(true));
    let ids: Vec<String> = stopped.map(|(_, id, _)| id).take(MAX_STOPPED).collect();
    if ids.is_empty() {
        return String::new();
    }
    format!(
        " [Background agents of this session stopped at that boundary: {}. Resume the ones whose results are still needed by sending each a short continuation with SendMessage to its agent ID, instead of starting that work again.]",
        ids.join(", ")
    )
}

/// Whether the last reply in this history is a quota refusal.
fn refused_for_quota(path: &Path) -> Option<bool> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(TAIL))).ok()?;
    let mut end = Vec::new();
    file.take(TAIL).read_to_end(&mut end).ok()?;
    let rows = end.split(|b| *b == b'\n').rev();
    let last = rows
        .filter_map(|row| serde_json::from_slice::<serde_json::Value>(row).ok())
        .find(|row| row["type"] == "assistant")?;
    Some(last["error"] == "rate_limit")
}

#[cfg(test)]
#[path = "../tests/unit/transcript.rs"]
mod tests;
