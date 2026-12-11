//! The Claude Code transcript (one JSON entry per line): a native history
//! the adapter follows in console mode and reads for late evidence.

use std::io::{Read, Seek, SeekFrom};

use daimon_adapter_kit::{JTurn, Journal, render};
use daimon_core::ids::AttemptId;
use serde_json::Value;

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

/// New complete entries of a transcript since `offset` (updated).
pub fn read_new(path: &str, offset: &mut u64) -> Vec<Value> {
    let Ok(mut f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    if f.seek(SeekFrom::Start(*offset)).is_err() {
        return Vec::new();
    }
    let mut buf = String::new();
    if f.read_to_string(&mut buf).is_err() {
        return Vec::new();
    }
    let Some(end) = buf.rfind('\n') else {
        return Vec::new();
    };
    *offset += end as u64 + 1;
    buf[..end]
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Attempts of a turn whose text the transcript shows as a user prompt.
pub fn evidence(journal: &Journal, t: &JTurn) -> Vec<AttemptId> {
    let Some(path) = &journal.transcript else {
        return Vec::new();
    };
    let mut offset = 0;
    let prompts: Vec<String> = read_new(path, &mut offset)
        .iter()
        .filter(|e| e["type"] == "user")
        .map(|e| render::norm(&text(&e["message"]["content"])))
        .collect();
    t.attempts
        .iter()
        .filter(|a| a.ack.is_none() && prompts.iter().any(|p| p.contains(&render::norm(&a.text))))
        .map(|a| a.attempt.clone())
        .collect()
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
