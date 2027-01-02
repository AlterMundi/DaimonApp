//! The messages of Claude Code, and the transcript it keeps of each session.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use daimon_adapter_kit::{End, Native};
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

/// What the API puts where a note stands for work it did not finish.
const CUT_NOTE: &str = "This part of the response was interrupted before it finished.";

/// What the model wrote between its tool calls. Since Opus 5.5 and Fable 5 the
/// API returns it as a `thinking` block with text and no longer as `text`
/// (`thinking.display: "updates"`, which Claude Code asks for by itself); the
/// reasoning comes in blocks of the same type, always empty. With another
/// display, which a setting of the person's can ask for
/// (`showThinkingSummaries`), the same field has a summary of the reasoning.
/// Claude Code says beside each message which one it has (`thinking_display`,
/// seen in 2.1.354): without that word nothing of it is told.
pub fn note(frame: &Value) -> String {
    if frame["thinking_display"] != "updates" {
        return String::new();
    }
    let content = frame["message"]["content"].as_array();
    let blocks = content.map_or(&[][..], Vec::as_slice);
    let notes: Vec<_> = blocks
        .iter()
        .filter(|b| b["type"] == "thinking")
        .filter_map(|b| b["thinking"].as_str().map(str::trim))
        .filter(|t| !t.is_empty() && *t != CUT_NOTE)
        .collect();
    notes.join("\n\n")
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
/// It looks for it in the directory of its workspace, so that one counts
/// before any other. Where that directory is not known, Claude Code itself
/// refuses to begin one that has one.
pub fn find(
    env: &[(String, String)],
    native: &str,
    workspace: &Path,
) -> Result<Option<String>, String> {
    let of = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v);
    let home = of("CLAUDE_CONFIG_DIR").map(PathBuf::from);
    let home = home.or_else(|| Some(Path::new(of("HOME")?).join(".claude")));
    let name = format!("{native}.jsonl");
    let look = |projects: &Path| {
        let own = directory(workspace).map(|d| projects.join(d).join(&name));
        if let Some(own) = own.filter(|p| p.is_file()) {
            return Ok(Some(own.display().to_string()));
        }
        for project in projects.read_dir()? {
            let project = project?.path();
            let path = project.join(&name);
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

/// The name Claude Code gives the project directory of a workspace. `None`:
/// it is not known (Claude Code shortens a long name).
fn directory(workspace: &Path) -> Option<String> {
    let workspace = workspace.canonicalize().ok()?;
    let name: String = (workspace.to_str()?.chars())
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    (name.len() <= 200).then_some(name)
}

/// The move of a transcript, written down before it is made: whoever opens
/// the session where it was knows that the move did not come to its end.
#[derive(Serialize, Deserialize)]
struct Moving {
    /// The workspace it goes on from.
    workspace: PathBuf,
    from: PathBuf,
    to: PathBuf,
}

/// Gives a file another name, which nothing may have.
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}

/// Moves a transcript from the project directory of the workspace `old` into
/// that of another (Claude Code keys sessions by working directory), and says
/// where it is. What is there already, as a copy that a change of seat left,
/// is kept under another name, as the account pool does. `moving`: where the
/// move is written down.
pub fn relocate(path: &str, old: &Path, new: &Path, moving: &Path) -> Result<String, String> {
    let from = PathBuf::from(path);
    let (Some(projects), Some(file)) = (from.parent().and_then(Path::parent), from.file_name())
    else {
        return Err("the record of the session has no place".into());
    };
    let name = directory(new).ok_or_else(|| {
        format!(
            "the path {} is too long for the record of the session to follow",
            new.display()
        )
    })?;
    let to = projects.join(name).join(file);
    if to != from {
        make(&from, &to, old, moving).map_err(|e| format!("the record of the session: {e}"))?;
    }
    Ok(to.display().to_string())
}

fn make(from: &Path, to: &Path, old: &Path, moving: &Path) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let row = serde_json::to_vec(&Moving {
        workspace: old.into(),
        from: from.into(),
        to: to.into(),
    })?;
    let new = moving.with_extension("new");
    std::fs::write(&new, row)?;
    std::fs::rename(&new, moving)?;
    if to.symlink_metadata().is_ok() {
        let at = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
        let mut aside = to.as_os_str().to_owned();
        aside.push(format!(".diverged-{}", at.as_micros()));
        rename(to, Path::new(&aside))?;
    }
    rename(from, to)
}

/// A session opens in this workspace: a move away from it that is written
/// down did not come to its end, and its transcript goes back to where it
/// was. Where there is one already, both stay as they are.
pub fn back(moving: &Path, workspace: &Path) -> Result<(), String> {
    let row = match std::fs::read(moving) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        row => row.map_err(|e| format!("the move of the session: {e}"))?,
    };
    let Moving {
        workspace: old,
        from,
        to,
    } = serde_json::from_slice(&row).map_err(|e| format!("the move of the session: {e}"))?;
    if old == workspace && to.exists() {
        match rename(&to, &from) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => eprintln!(
                "the session has a record where it is and one where it was to move: both stay"
            ),
            done => done.map_err(|e| format!("the record of the session: {e}"))?,
        }
    }
    std::fs::remove_file(moving).map_err(|e| format!("the move of the session: {e}"))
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
    use std::path::{Path, PathBuf};

    #[test]
    fn the_record_of_a_session_is_found_wherever_it_worked() {
        let dir = std::env::temp_dir().join(format!("transcript-find-{}", std::process::id()));
        let env = [("CLAUDE_CONFIG_DIR".into(), dir.display().to_string())];
        assert_eq!(super::find(&env, "n1", Path::new("/nowhere")), Ok(None));
        let projects = dir.join("projects");
        assert!(std::fs::create_dir_all(projects.join("-w")).is_ok());
        assert!(std::fs::write(projects.join("a-file"), "").is_ok());
        assert_eq!(super::find(&env, "n1", Path::new("/nowhere")), Ok(None));
        let path = projects.join("-w/n1.jsonl");
        assert!(std::fs::write(&path, "").is_ok());
        assert_eq!(
            super::find(&env, "n1", Path::new("/nowhere")),
            Ok(Some(path.display().to_string()))
        );
        // What cannot be looked at is not missing.
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        assert!(std::os::unix::fs::symlink("projects", projects).is_ok());
        assert!(super::find(&env, "n1", Path::new("/nowhere")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A move that did not come to its end is taken back, and no move of
    /// either way takes the place of another record.
    #[test]
    fn a_move_replaces_no_record() -> Result<(), Box<dyn std::error::Error>> {
        let base = std::env::temp_dir().join(format!("transcript-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base)?;
        let base = base.canonicalize()?;
        let [old, new] = ["old", "new"].map(|n| base.join(n));
        std::fs::create_dir_all(&old)?;
        std::fs::create_dir_all(&new)?;
        let env = [("CLAUDE_CONFIG_DIR".into(), base.display().to_string())];
        let moving = base.join("moving.json");
        let place = |w: &Path| -> Option<PathBuf> {
            Some(
                base.join("projects")
                    .join(super::directory(w)?)
                    .join("n1.jsonl"),
            )
        };
        let [at_old, at_new] = [&old, &new].map(|w| place(w).unwrap_or_default());
        let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
        let found = |w: &Path| super::find(&env, "n1", w).ok().flatten().map(PathBuf::from);
        let go = || super::relocate(&at_old.display().to_string(), &old, &new, &moving);
        std::fs::create_dir_all(at_old.parent().ok_or("no parent")?)?;
        std::fs::write(&at_old, "whole")?;
        go()?;
        assert_eq!(
            (found(&old), found(&new)),
            (Some(at_new.clone()), Some(at_new.clone()))
        );
        // It opens where it was: it goes back. Where it went, it stays.
        super::back(&moving, &old)?;
        assert_eq!((read(&at_old).as_str(), at_new.exists()), ("whole", false));
        go()?;
        super::back(&moving, &new)?;
        super::back(&moving, &old)?;
        assert_eq!((at_old.exists(), read(&at_new).as_str()), (false, "whole"));
        // A record in each place: each session finds its own, and both stay.
        std::fs::write(&at_old, "longer whole")?;
        assert_eq!(
            (found(&old), found(&new)),
            (Some(at_old.clone()), Some(at_new.clone()))
        );
        go()?;
        assert_eq!(read(&at_new), "longer whole");
        let dir = at_new.parent().ok_or("no parent")?;
        let kept: Vec<_> = dir.read_dir()?.flatten().map(|f| read(&f.path())).collect();
        assert_eq!(kept.len(), 2);
        assert!(kept.contains(&"whole".to_string()), "{kept:?}");
        std::fs::write(&at_old, "another")?;
        super::back(&moving, &old)?;
        assert_eq!(
            (read(&at_old).as_str(), read(&at_new).as_str()),
            ("another", "longer whole")
        );
        // The name of a long path is Claude Code's own: nothing is moved.
        let long = base.join("a".repeat(120)).join("b".repeat(120));
        std::fs::create_dir_all(&long)?;
        assert!(super::relocate(&at_old.display().to_string(), &old, &long, &moving).is_err());
        assert_eq!(read(&at_old), "another");
        std::fs::remove_dir_all(&base)?;
        Ok(())
    }
}
