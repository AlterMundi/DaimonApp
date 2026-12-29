//! The messages of Claude Code, and the transcript it keeps of each session.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use daimon_adapter_kit::{End, Native};
use daimon_core::model::EarlyStop;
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

/// The provider's filter stopped a reply and Claude asks again by itself: the
/// answer may be a stub. Claude says it as it asks (`refusal_retry`) and counts
/// it in the result, which a turn that ends at its Stop hook does not wait for.
pub fn filtered(v: &Value) -> Option<Native> {
    let stopped = match v["type"].as_str()? {
        "user" => v["refusal_retry"] == true && v["parent_tool_use_id"].is_null(),
        "result" => v["safety_stops"].as_u64().is_some_and(|n| n > 0),
        _ => false,
    };
    stopped.then(|| {
        Native::StoppedEarly(EarlyStop {
            reason: EarlyStop::SAFETY_STOPS.into(),
            ..EarlyStop::default()
        })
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
mod tests {
    #[test]
    fn the_record_of_a_session_is_found_wherever_it_worked() {
        let dir = std::env::temp_dir().join(format!("transcript-find-{}", std::process::id()));
        let env = [("CLAUDE_CONFIG_DIR".into(), dir.display().to_string())];
        assert_eq!(super::find(&env, "n1"), Ok(None));
        let projects = dir.join("projects");
        assert!(std::fs::create_dir_all(projects.join("-w")).is_ok());
        assert!(std::fs::write(projects.join("a-file"), "").is_ok());
        assert_eq!(super::find(&env, "n1"), Ok(None));
        let path = projects.join("-w/n1.jsonl");
        assert!(std::fs::write(&path, "").is_ok());
        assert_eq!(
            super::find(&env, "n1"),
            Ok(Some(path.display().to_string()))
        );
        // What cannot be looked at is not missing.
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        assert!(std::os::unix::fs::symlink("projects", projects).is_ok());
        assert!(super::find(&env, "n1").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
