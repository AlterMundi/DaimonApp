//! The Claude Code transcript (one JSON entry per line): a native history
//! the adapter follows in console mode and reads for late evidence.

use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::os::unix::fs::{FileExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};

use daimon_adapter_kit::{End, Journal};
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

/// Whether this content is what Claude writes where a turn was interrupted: a
/// list of one text block. The same words typed by a person are a plain string.
pub fn interrupted(content: &Value) -> bool {
    let Some([block]) = content.as_array().map(Vec::as_slice) else {
        return false;
    };
    matches!(
        block["text"].as_str(),
        Some("[Request interrupted by user]" | "[Request interrupted by user for tool use]")
    )
}

/// The prompt of an entry that someone submitted, by the entry's own marks and
/// never by its words: what the console wrote for itself (the summary of a
/// compaction, a hook's reason) is marked so, and a prompt that joined a
/// running turn is an attachment.
pub fn typed(e: &Value) -> Option<String> {
    let attached = &e["attachment"];
    let (marks, content) = match e["type"].as_str()? {
        "user" => (e, &e["message"]["content"]),
        "attachment"
            if attached["type"] == "queued_command"
                && attached["commandMode"] != "task-notification" =>
        {
            (attached, &attached["prompt"])
        }
        _ => return None,
    };
    let its_own = ["isMeta", "isCompactSummary", "isSidechain"]
        .iter()
        .any(|mark| marks[*mark] == true);
    let text = text(content);
    let its_own = its_own || content[0]["type"] == "tool_result" || interrupted(content);
    (!its_own && !text.trim().is_empty()).then_some(text)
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
    /// FNV-1a of every byte counted (the whole prefix up to the offset),
    /// kept incrementally: what an anchor taken now stands after (see
    /// [`Cursor::boundary`]).
    prefix: u64,
    /// The transcript ends with an incomplete line now.
    partial: bool,
    /// The last count succeeded.
    known: bool,
    /// Bytes read so far (for the latency benchmark).
    pub bytes_read: u64,
}

impl Cursor {
    /// A reference to the exact boundary the last count stands at: the
    /// length of the whole prefix before it (every complete line) and a
    /// stable hash of that prefix (FNV-1a, kept incrementally). None when
    /// the transcript ends with an incomplete line (that line may become
    /// anything) or the count failed: what is anchored there stays
    /// unconfirmed.
    pub fn boundary(&self) -> Option<String> {
        if self.partial || !self.known {
            return None;
        }
        Some(format!("v3:{}:{:016x}", self.offset, self.prefix))
    }

    /// The end of the last complete line counted, in bytes.
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// The same count as [`lines`] (a last line without its newline
    /// counts), read incrementally.
    pub fn lines(&mut self, path: Option<&str>) -> Option<u64> {
        self.known = false;
        let Some(p) = path else {
            self.reset("", 0, 0);
            self.known = true;
            return Some(0);
        };
        let meta = match std::fs::metadata(p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.reset(p, 0, 0);
                self.known = true;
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
        self.known = r.is_ok();
        r.ok().or_else(|| {
            self.reset("", 0, 0);
            None
        })
    }

    fn reset(&mut self, path: &str, dev: u64, ino: u64) {
        self.path = path.to_string();
        (self.dev, self.ino, self.offset, self.lines) = (dev, ino, 0, 0);
        self.tail.clear();
        self.prefix = FNV_BASIS;
        self.partial = false;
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
        self.prefix = fnv_more(self.prefix, &new[..complete]);
        self.partial = complete < new.len();
        self.offset += complete as u64;
        let mut tail = std::mem::take(&mut self.tail);
        tail.extend_from_slice(&new[..complete]);
        let keep = tail.len().saturating_sub(FINGERPRINT);
        tail.drain(..keep);
        self.tail = tail;
        Ok(self.lines + u64::from(complete < new.len()))
    }
}

/// FNV-1a, 64 bits: stable across builds, so a journal written by one
/// release is read by the next; extendable byte by byte.
const FNV_BASIS: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv_more(h: u64, bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(h, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

/// The user prompts and the positions of anchor references, from one read
/// of the transcript (review of #1579 r2, r3). A reference names the whole
/// prefix the transcript held before the send (its length and hash); it is
/// placed only where the transcript still begins with exactly that prefix,
/// ending at a line boundary, and its position is the number of lines in
/// it. Prepended or rewritten history, an old journal's reference, or
/// anything else not verifiable is unknown (None): the attempt stays
/// unconfirmed. No line is matched on its own, so no copy of a line can
/// stand in for the boundary.
pub fn history_with_anchors(
    journal: &Journal,
    refs: &[String],
) -> (Vec<(u64, String)>, Vec<Option<u64>>) {
    let body = journal
        .transcript
        .as_ref()
        .and_then(|p| std::fs::read(p).ok());
    let Some(body) = body else {
        return (Vec::new(), refs.iter().map(|_| None).collect());
    };
    let history = String::from_utf8_lossy(&body)
        .lines()
        .enumerate()
        .filter_map(|(i, l)| {
            let e: Value = serde_json::from_str(l).ok()?;
            (e["type"] == "user").then(|| (i as u64, text(&e["message"]["content"])))
        })
        .filter(|(_, t)| !t.trim().is_empty())
        .collect();
    let place =
        |r: &String| prefix(&body, r).map(|p| p.iter().fold(0, |n, b| n + u64::from(*b == b'\n')));
    (history, refs.iter().map(place).collect())
}

/// The part of a transcript that an anchor reference stands after, if the
/// transcript still begins with exactly that.
fn prefix<'a>(body: &'a [u8], reference: &str) -> Option<&'a [u8]> {
    let mut parts = reference.split(':');
    if parts.next() != Some("v3") {
        return None;
    }
    let len: usize = parts.next()?.parse().ok()?;
    let hash = u64::from_str_radix(parts.next()?, 16).ok()?;
    if parts.next().is_some() {
        return None;
    }
    let prefix = body.get(..len)?;
    let whole_lines = prefix.last().is_none_or(|b| *b == b'\n');
    (whole_lines && fnv_more(FNV_BASIS, prefix) == hash).then_some(prefix)
}

/// Where in this transcript an anchor reference stands, in bytes.
pub fn offset(path: &str, reference: &str) -> Option<u64> {
    let body = std::fs::read(path).ok()?;
    prefix(&body, reference).map(|p| p.len() as u64)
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
    use super::Cursor;
    use std::io::Write as _;

    fn append(path: &std::path::Path, s: &str) {
        let f = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path);
        assert!(f.and_then(|mut f| f.write_all(s.as_bytes())).is_ok());
    }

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

    /// What somebody submitted is told by the marks of its entry, not by its
    /// words (review of #1710, r3).
    #[test]
    fn what_the_console_wrote_for_itself_is_known_by_its_marks() {
        use serde_json::json;
        let words = "This session is being continued from a previous conversation";
        let user = |marks: serde_json::Value| {
            let mut e = json!({ "type": "user", "message": { "content": words } });
            if let (Some(e), Some(marks)) = (e.as_object_mut(), marks.as_object()) {
                e.extend(marks.clone());
            }
            super::typed(&e)
        };
        assert_eq!(user(json!({})).as_deref(), Some(words));
        for mark in ["isMeta", "isCompactSummary", "isSidechain"] {
            assert_eq!(user(json!({ mark: true })), None);
        }
        let joined = |mode: &str| {
            super::typed(&json!({ "type": "attachment", "attachment":
                { "type": "queued_command", "commandMode": mode, "prompt": words } }))
        };
        assert_eq!(joined("prompt").as_deref(), Some(words));
        assert_eq!(joined("task-notification"), None);
        for words in [
            "[Request interrupted by user]",
            "[Request interrupted by user for tool use]",
        ] {
            let typed = |content: serde_json::Value| {
                super::typed(&json!({ "type": "user", "message": { "content": content } }))
            };
            assert_eq!(typed(json!(words)).as_deref(), Some(words));
            assert_eq!(typed(json!([{ "type": "text", "text": words }])), None);
        }
    }

    fn entry(kind: &str, uuid: &str, text: &str) -> String {
        format!(
            "{}\n",
            serde_json::json!({ "type": kind, "uuid": uuid, "message": { "role": kind, "content": text } })
        )
    }

    /// Review of #1579 (r1, r2, r3), P1: a steer is credited only by an
    /// entry after the exact prefix the transcript held when it was sent.
    /// The reference is the whole prefix (length and hash, kept
    /// incrementally); it is verified only where the transcript still
    /// begins with it. A rewrite that prepends context (which can move an
    /// earlier copy of the last line to the old boundary's offset) is not
    /// verifiable, so nothing is credited; a genuine entry after a
    /// verified prefix credits one.
    #[test]
    fn only_an_entry_after_the_exact_prefix_credits_a_steer() {
        use daimon_adapter_kit::Journal;
        use daimon_adapter_kit::driver::credit;
        use daimon_adapter_kit::journal::JAttempt;
        use daimon_core::contract::SteerAck;
        use daimon_core::ids::AttemptId;
        let dir = std::env::temp_dir().join(format!("transcript-anchor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let path = dir.join("t.jsonl");
        let journal = Journal {
            transcript: path.to_str().map(str::to_string),
            ..Journal::default()
        };
        // Attempts credited from one read of the transcript.
        let credited = |reference: Option<&String>| {
            let refs: Vec<String> = reference.into_iter().cloned().collect();
            let (history, at) = super::history_with_anchors(&journal, &refs);
            let at = at.first().copied().flatten();
            let mut a = vec![JAttempt {
                attempt: AttemptId::new("a-1"),
                text: "seguí".into(),
                steer: true,
                ack: None,
                anchor: at,
                anchor_id: reference.cloned(),
            }];
            let mut used = vec![false; history.len()];
            let claims = vec![("seguí".to_string(), at, AttemptId::new("a-1"))];
            credit(&history, &mut used, &claims, &mut a);
            usize::from(a[0].ack == Some(SteerAck::Incorporated))
        };
        let bare = |text: &str| {
            format!(
                "{}\n",
                serde_json::json!({ "type": "user", "message": { "role": "user", "content": text } })
            )
        };
        // SabioAstra's case: a marker, "seguí", an identical marker.
        let marker = entry("assistant", "m", "marker");
        let before = marker.clone() + &bare("seguí") + &marker;
        assert!(std::fs::write(&path, &before).is_ok());
        let mut cursor = Cursor::default();
        assert_eq!(cursor.lines(path.to_str()), Some(3));
        let reference = cursor.boundary();
        assert!(reference.as_deref().is_some_and(|r| r.starts_with("v3:")));
        assert_eq!(
            credited(reference.as_ref()),
            0,
            "nothing after the boundary yet"
        );
        // Prepended context as long as the marker and "seguí": the first
        // marker now sits where the last one was, the old "seguí" after it.
        let context = format!("{}\n", "x".repeat(marker.len() + bare("seguí").len() - 1));
        let shifted = context + &before;
        assert!(std::fs::write(&path, &shifted).is_ok());
        assert_eq!(
            credited(reference.as_ref()),
            0,
            "the earlier seguí never credits"
        );
        assert!(std::fs::write(&path, shifted + &entry("user", "c", "seguí")).is_ok());
        assert_eq!(
            credited(reference.as_ref()),
            0,
            "an unverifiable prefix credits nothing"
        );
        // The prefix intact and a genuine entry after it: one.
        assert!(std::fs::write(&path, before.clone() + &entry("user", "c", "seguí")).is_ok());
        assert_eq!(credited(reference.as_ref()), 1);
        // The prefix intact but rewritten inside (same length): nothing.
        let edited = before.replacen("marker", "markes", 1) + &entry("user", "c", "seguí");
        assert!(std::fs::write(&path, edited).is_ok());
        assert_eq!(credited(reference.as_ref()), 0);
        // An incremental count gives the same reference as a fresh one.
        assert!(std::fs::write(&path, &before).is_ok());
        let mut grown = Cursor::default();
        assert!(std::fs::write(&path, marker.clone()).is_ok());
        assert_eq!(grown.lines(path.to_str()), Some(1));
        assert!(std::fs::write(&path, &before).is_ok());
        assert_eq!(grown.lines(path.to_str()), Some(3));
        assert_eq!(grown.boundary(), reference);
        // Old journals' references (a line hash, a uuid) are unconfirmed.
        assert!(std::fs::write(&path, before.clone() + &entry("user", "c", "seguí")).is_ok());
        assert_eq!(credited(Some(&"v2:0:0:0".to_string())), 0);
        assert_eq!(credited(Some(&"m".to_string())), 0);
        // A partial last line at the send: no reference.
        assert!(std::fs::write(&path, before.clone() + "{\"type\":\"user\"").is_ok());
        let mut partial = Cursor::default();
        assert_eq!(partial.lines(path.to_str()), Some(4));
        assert_eq!(partial.boundary(), None);
        // An empty transcript: the start, verified.
        let empty = dir.join("e.jsonl");
        let mut start = Cursor::default();
        assert_eq!(start.lines(empty.to_str()), Some(0));
        assert_eq!(start.boundary().as_deref(), Some("v3:0:cbf29ce484222325"));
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
