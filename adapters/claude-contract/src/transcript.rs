//! The Claude Code transcript (one JSON entry per line): a native history
//! the adapter follows in console mode and reads for late evidence.

use std::io::{Read, Seek, SeekFrom};

use daimon_adapter_kit::Journal;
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

/// The user prompts of a transcript with their line numbers.
pub fn history(journal: &Journal) -> Vec<(u64, String)> {
    let Some(path) = &journal.transcript else {
        return Vec::new();
    };
    let Ok(body) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    body.lines()
        .enumerate()
        .filter_map(|(i, l)| {
            let e: Value = serde_json::from_str(l).ok()?;
            (e["type"] == "user").then(|| (i as u64, text(&e["message"]["content"])))
        })
        .filter(|(_, t)| !t.trim().is_empty())
        .collect()
}

/// The number of lines a transcript holds now (the anchor of a new prompt).
/// None when it cannot be read: the position is unknown, not zero.
pub fn lines(path: Option<&str>) -> Option<u64> {
    match path {
        // A session with no transcript yet starts at its beginning.
        None => Some(0),
        Some(p) if !std::path::Path::new(p).exists() => Some(0),
        Some(p) => std::fs::read_to_string(p)
            .ok()
            .map(|b| b.lines().count() as u64),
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
    fn an_unreadable_transcript_has_no_position() {
        let dir = std::env::temp_dir().join(format!("transcript-test-{}", std::process::id()));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        // A directory where the transcript should be: it exists, it cannot be read.
        assert_eq!(super::lines(dir.to_str()), None);
        assert_eq!(super::lines(None), Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
