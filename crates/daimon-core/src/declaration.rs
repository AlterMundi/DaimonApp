//! The `<daimon-result>` declaration a harness appends to an answer that
//! addresses session-request instructions: which requests it answers, which
//! instructions it covered, completed or deferred. It is evidence for the
//! requesting side, never words for a person: the old engine strips it from
//! every human-facing text and from history, and so does the core (M5
//! finding 2).
//!
//! The reader and the disposition rule are [`result`], the one contract the
//! core and the engine flag's obligation ledger share (cross-check item 8).

mod result;

pub use result::{Declaration, Disposition, disposition, rule, split};

/// The answer as a person sees it (no declaration, valid or not).
pub fn strip(text: &str) -> String {
    split(text).0.to_string()
}

/// The same while it is being written: nor one that is not closed yet.
pub fn draft(text: &str) -> String {
    use result::{CLOSE, OPEN};
    let mut text = split(text).0;
    if let Some(at) = text.rfind(OPEN).filter(|at| !text[*at..].contains(CLOSE)) {
        text = &text[..at];
    }
    if let Some(at) = text.rfind('<').filter(|at| OPEN.starts_with(&text[*at..])) {
        text = &text[..at];
    }
    text.to_string()
}

/// The native receiver's resolution for one instruction answered by the
/// texts given ([`disposition`]): settled when one of them is a declared
/// completion of one of its `requests` that covers it (by one of `names`
/// or of its `requests`). No answer at all keeps it settled (it arrived
/// answered); any other answer leaves it open.
pub fn completes(texts: &[String], names: &[&str], requests: &[String]) -> bool {
    let requests: Vec<&str> = requests.iter().map(String::as_str).collect();
    texts.is_empty()
        || texts.iter().any(|t| {
            disposition(split(t).1.as_ref(), names, &requests) == Some(Disposition::Completed)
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

#[cfg(test)]
mod tests {
    use super::draft;

    #[test]
    fn a_draft_shows_no_declaration_half_written() {
        let whole = "Done.\n<daimon-result>{\"requests\":[]}</daimon-result>";
        for end in "Done.\n<".len()..=whole.len() {
            assert_eq!(draft(&whole[..end]).trim_end(), "Done.", "{end}");
        }
        assert_eq!(draft("if a < b"), "if a < b");
        assert_eq!(draft("a <b> c"), "a <b> c");
    }
}
