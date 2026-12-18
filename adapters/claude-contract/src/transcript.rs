//! The messages of Claude Code, and the transcript it keeps of each session.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use daimon_adapter_kit::End;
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
