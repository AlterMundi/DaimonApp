//! Continuity text for a fresh native session of a topic whose retained
//! session grew past the owner's context threshold.

pub(super) const SEED_EXCHANGES: i64 = 6;
pub(super) const SEED_TEXT: usize = 1200;

pub(super) fn clip(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// Quoted source text that cannot forge a worker marker.
pub(super) fn neutral(text: &str) -> String {
    [
        "[Gateway original ",
        "[Gateway continuity block",
        "[end Gateway continuity block]",
    ]
    .iter()
    .fold(text.to_owned(), |text, marker| {
        text.replace(marker, &format!("[quoted {}", &marker[1..]))
    })
}
