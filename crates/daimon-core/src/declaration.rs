//! The `<daimon-result>` declaration a harness appends to an answer that
//! addresses session-request instructions: which requests it answers, which
//! instructions it covered, completed or deferred. It is evidence for the
//! requesting side, never words for a person: the old engine strips it from
//! every human-facing text and from history, and so does the core (M5
//! finding 2).

use serde::Deserialize;

/// A parsed declaration.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Declaration {
    /// The requests it answers.
    #[serde(default)]
    pub requests: Vec<String>,
    /// The instructions it covered.
    #[serde(default)]
    pub covered: Vec<String>,
    /// Requests completed (addressing one is not completing it).
    #[serde(default)]
    pub completed: Vec<String>,
    /// Instructions left open on purpose.
    #[serde(default)]
    pub deferred: Vec<String>,
}

const OPEN: &str = "<daimon-result>";
const CLOSE: &str = "</daimon-result>";

/// The answer without a trailing declaration, and the declaration when it
/// parses. A block that does not parse is still removed from the text: it is
/// never shown to a person.
pub fn split(text: &str) -> (&str, Option<Declaration>) {
    let trimmed = text.trim_end();
    let Some(start) = trimmed.rfind(OPEN) else {
        return (text, None);
    };
    let Some(raw) = trimmed[start + OPEN.len()..].strip_suffix(CLOSE) else {
        return (text, None);
    };
    let body = trimmed[..start].trim_end();
    (body, serde_json::from_str(raw.trim()).ok())
}

/// The answer as a person sees it (no declaration).
pub fn strip(text: &str) -> String {
    split(text).0.to_string()
}

/// The native receiver's resolution for one instruction answered by the
/// texts given (`daimon_engine_flag::disposition`): settled when a
/// declaration covers it (by one of `names` or of its `requests`) and
/// completes one of its requests. No answer at all keeps it settled (it
/// arrived answered); any other answer leaves it open.
pub fn completes(texts: &[String], names: &[&str], requests: &[String]) -> bool {
    texts.is_empty()
        || texts.iter().filter_map(|t| split(t).1).any(|d| {
            d.covered
                .iter()
                .any(|id| names.contains(&id.as_str()) || requests.contains(id))
                && d.completed.iter().any(|id| requests.contains(id))
        })
}

/// The session request an original executes, named in its author
/// (`session_request <request> from <conversation>`).
pub fn request_of(author: &str) -> Option<&str> {
    let (id, _) = author
        .strip_prefix("session_request ")?
        .split_once(" from ")?;
    Some(id)
}
