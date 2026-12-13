//! The Claude Code transcript (one JSON entry per line): a native history
//! the adapter follows in console mode and reads for late evidence.

use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{FileExt as _, MetadataExt as _};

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
/// None when it cannot be read: the position is unknown, not zero. Reads
/// the whole file: the oracle [`Cursor::lines`] (which the adapter uses)
/// is checked against.
#[cfg(test)]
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

/// Bytes before the cursor's offset kept to recognise the same content.
const FINGERPRINT: usize = 64;

/// Where a transcript was counted up to (cross-check a2), so a new
/// prompt's anchor reads only what the transcript gained since the last
/// one, not the whole file: the file's identity (path, device, inode), the
/// offset after its last complete line, the complete lines before it and
/// the bytes just before it. A rotation (another file at the path), a
/// truncation, or a rewrite of the counted part (the bytes before the
/// offset differ) starts the count again from the beginning; an error
/// leaves the position unknown. A restart starts with an empty cursor.
#[derive(Debug, Clone, Default)]
pub struct Cursor {
    path: String,
    dev: u64,
    ino: u64,
    offset: u64,
    lines: u64,
    tail: Vec<u8>,
    /// The uuid of the last complete entry counted that has one: what an
    /// anchor taken now stands after (see [`position_after`]).
    pub last_uuid: Option<String>,
    /// Bytes read so far (for the latency benchmark).
    pub bytes_read: u64,
}

impl Cursor {
    /// The same count as [`lines`] (a last line without its newline
    /// counts), read incrementally.
    pub fn lines(&mut self, path: Option<&str>) -> Option<u64> {
        let Some(p) = path else {
            self.reset("", 0, 0);
            return Some(0);
        };
        let meta = match std::fs::metadata(p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.reset(p, 0, 0);
                return Some(0);
            }
            Ok(m) if m.is_file() => m,
            _ => {
                self.reset("", 0, 0);
                return None;
            }
        };
        let counted = self.path == p
            && self.dev == meta.dev()
            && self.ino == meta.ino()
            && meta.len() >= self.offset;
        let r = std::fs::File::open(p).and_then(|f| {
            if !(counted && self.same_tail(&f)?) {
                self.reset(p, meta.dev(), meta.ino());
            }
            self.advance(&f)
        });
        r.ok().or_else(|| {
            self.reset("", 0, 0);
            None
        })
    }

    fn reset(&mut self, path: &str, dev: u64, ino: u64) {
        self.path = path.to_string();
        (self.dev, self.ino, self.offset, self.lines) = (dev, ino, 0, 0);
        self.tail.clear();
        self.last_uuid = None;
    }

    /// The bytes before the offset are still the ones counted.
    fn same_tail(&mut self, f: &std::fs::File) -> std::io::Result<bool> {
        let mut now = vec![0; self.tail.len()];
        let start = self.offset - self.tail.len() as u64;
        f.read_exact_at(&mut now, start)?;
        self.bytes_read += now.len() as u64;
        Ok(now == self.tail)
    }

    /// Counts the complete lines after the offset and moves past them;
    /// returns the count with a last partial line.
    fn advance(&mut self, mut f: &std::fs::File) -> std::io::Result<u64> {
        f.seek(SeekFrom::Start(self.offset))?;
        let mut new = Vec::new();
        f.read_to_end(&mut new)?;
        self.bytes_read += new.len() as u64;
        let complete = new.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        self.lines += new[..complete]
            .iter()
            .fold(0, |n, b| n + u64::from(*b == b'\n'));
        if let Some(id) = new[..complete]
            .split(|b| *b == b'\n')
            .rev()
            .find_map(entry_uuid)
        {
            self.last_uuid = Some(id);
        }
        self.offset += complete as u64;
        let mut tail = std::mem::take(&mut self.tail);
        tail.extend_from_slice(&new[..complete]);
        let keep = tail.len().saturating_sub(FINGERPRINT);
        tail.drain(..keep);
        self.tail = tail;
        Ok(self.lines + u64::from(complete < new.len()))
    }
}

/// The uuid of one transcript line, if it is an entry that has one.
fn entry_uuid(line: &[u8]) -> Option<String> {
    if line.is_empty() {
        return None;
    }
    let e: Value = serde_json::from_slice(line).ok()?;
    e["uuid"].as_str().map(str::to_string)
}

/// The position just after the entry with this uuid in the transcript now
/// (line numbers as [`history`] gives them; the last such entry if it
/// appears more than once). None when the transcript cannot be read or no
/// entry has it: whatever was anchored on it stays unconfirmed.
pub fn position_after(journal: &Journal, uuid: &str) -> Option<u64> {
    let body = std::fs::read(journal.transcript.as_ref()?).ok()?;
    body.split(|b| *b == b'\n')
        .enumerate()
        .filter(|(_, l)| entry_uuid(l).as_deref() == Some(uuid))
        .map(|(i, _)| i as u64 + 1)
        .last()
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
    use super::Cursor;
    use std::io::Write as _;

    fn append(path: &std::path::Path, s: &str) {
        let f = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path);
        assert!(f.and_then(|mut f| f.write_all(s.as_bytes())).is_ok());
    }

    /// The incremental count is always the whole-file count, and a
    /// gained line costs only its own bytes.
    #[test]
    fn the_cursor_counts_as_the_whole_file_does() {
        let dir = std::env::temp_dir().join(format!("transcript-cursor-{}", std::process::id()));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let path = dir.join("t.jsonl");
        let p = path.to_str();
        let mut c = Cursor::default();
        // No transcript yet: the beginning.
        assert_eq!(c.lines(p), Some(0));
        append(&path, "{\"a\":1}\n{\"b\":2}\n");
        assert_eq!(c.lines(p), super::lines(p));
        let before = c.bytes_read;
        // A partial line counts, as str::lines counts it, and is not
        // passed until it is complete.
        append(&path, "{\"c\":");
        assert_eq!(c.lines(p), Some(3));
        assert_eq!(c.lines(p), super::lines(p));
        append(&path, "3}\n\n");
        assert_eq!(c.lines(p), super::lines(p));
        assert_eq!(c.lines(p), Some(4));
        assert!(
            c.bytes_read - before < 64 * 4 + 40,
            "only the new bytes and the fingerprint are read"
        );
        // Truncation: counted again from the start.
        assert!(std::fs::write(&path, "x\n").is_ok());
        assert_eq!(c.lines(p), Some(1));
        // A rewrite in place that keeps the length or grows: the counted
        // bytes changed, so it counts again.
        assert!(std::fs::write(&path, "y\nz\nw\n").is_ok());
        assert_eq!(c.lines(p), Some(3));
        // Rotation: another file at the path.
        let other = dir.join("u.jsonl");
        assert!(std::fs::write(&other, "1\n2\n3\n4\n5\n").is_ok());
        assert!(std::fs::rename(&other, &path).is_ok());
        assert_eq!(c.lines(p), Some(5));
        // A restart: a new cursor counts the whole file once.
        assert_eq!(Cursor::default().lines(p), Some(5));
        // Unreadable: unknown, not zero; readable again: counted.
        assert!(std::fs::remove_file(&path).is_ok());
        assert!(std::fs::create_dir(&path).is_ok());
        assert_eq!(c.lines(p), None);
        assert!(std::fs::remove_dir(&path).is_ok());
        assert_eq!(c.lines(p), Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn entry(kind: &str, uuid: &str, text: &str) -> String {
        format!(
            "{}\n",
            serde_json::json!({ "type": kind, "uuid": uuid, "message": { "role": kind, "content": text } })
        )
    }

    /// Review of #1579, P1: a steer is never credited from an entry that
    /// was in the transcript before it was sent, even after a rewrite that
    /// moves that entry past the recorded line number. The anchor is the
    /// last entry's uuid; if that entry is gone, the attempt stays
    /// unconfirmed. A genuine later entry is still credited.
    #[test]
    fn a_rewritten_transcript_never_credits_an_earlier_identical_entry() {
        use daimon_adapter_kit::Journal;
        use daimon_adapter_kit::driver::credit;
        use daimon_adapter_kit::journal::JAttempt;
        use daimon_core::contract::SteerAck;
        use daimon_core::ids::AttemptId;
        let dir = std::env::temp_dir().join(format!("transcript-anchor-{}", std::process::id()));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let path = dir.join("t.jsonl");
        // Before the steer: an earlier identical prompt, then the last entry.
        assert!(
            std::fs::write(
                &path,
                entry("user", "a", "fix it") + &entry("assistant", "c", "done")
            )
            .is_ok()
        );
        let mut cursor = Cursor::default();
        let anchor = cursor.lines(path.to_str());
        assert_eq!((anchor, cursor.last_uuid.as_deref()), (Some(2), Some("c")));
        let journal = Journal {
            transcript: path.to_str().map(str::to_string),
            ..Journal::default()
        };
        let credited = |at: Option<u64>| {
            let history = super::history(&journal);
            let mut a = vec![JAttempt {
                attempt: AttemptId::new("a-1"),
                text: "fix it".into(),
                steer: true,
                ack: None,
                anchor: at,
                anchor_id: Some("c".into()),
            }];
            let mut used = vec![false; history.len()];
            let claims = vec![("fix it".to_string(), at, AttemptId::new("a-1"))];
            credit(&history, &mut used, &claims, &mut a);
            a[0].ack == Some(SteerAck::Incorporated)
        };
        // A rewrite moves the earlier prompt to line 2 (the recorded number)
        // and the anchor entry after it.
        let rewritten = entry("assistant", "d", "context")
            + &entry("assistant", "e", "more")
            + &entry("user", "a", "fix it")
            + &entry("assistant", "c", "done");
        assert!(std::fs::write(&path, &rewritten).is_ok());
        assert!(
            credited(anchor),
            "the recorded number alone would credit it"
        );
        let placed = super::position_after(&journal, "c");
        assert_eq!(placed, Some(4));
        assert!(!credited(placed), "placed by its entry, nothing after it");
        // The anchor entry is gone: unknown, unconfirmed.
        assert!(std::fs::write(&path, entry("user", "a", "fix it")).is_ok());
        assert_eq!(super::position_after(&journal, "c"), None);
        assert!(!credited(None));
        // A genuine entry after the anchor entry is credited.
        assert!(std::fs::write(&path, rewritten + &entry("user", "f", "fix it")).is_ok());
        assert!(credited(super::position_after(&journal, "c")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_transcript_has_no_position() {
        let dir = std::env::temp_dir().join(format!("transcript-test-{}", std::process::id()));
        assert!(std::fs::create_dir_all(&dir).is_ok());
        // A directory where the transcript should be: it exists, it cannot be read.
        assert_eq!(super::lines(dir.to_str()), None);
        assert_eq!(super::lines(None), Some(0));
        assert_eq!(Cursor::default().lines(dir.to_str()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
