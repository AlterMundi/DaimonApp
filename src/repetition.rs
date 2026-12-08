//! Repetition breaker: tells when a session keeps saying the same thing.
//!
//! Pure text logic, shared by every outgoing path (completed turns, console
//! output projected outside a turn, goal continuations). Normalization removes
//! what changes between otherwise identical messages (case, whitespace,
//! punctuation, markdown, digits and clock times); similarity is a normalized
//! edit distance over characters, so it works the same in every language and
//! script and uses no word lists. See docs/silence-supervision.md.

/// Normalized text longer than this is compared on its first characters only.
pub(crate) const COMPARED_CHARS: usize = 1500;

/// What the breaker needs from configuration, already clamped to safe bounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RepetitionPolicy {
    /// Consecutive near-duplicate outputs (the first one included) that trip it.
    pub consecutive: i64,
    /// Similarity in [0, 1] at or above which two outputs are near-duplicates.
    pub similarity: f64,
    /// How many of the previous outputs a new one is compared with.
    pub lookback: usize,
    /// Only earlier outputs this recent (milliseconds) can continue a streak:
    /// a runaway loop repeats within minutes, a scheduled check does not.
    pub window_ms: i64,
}

impl Default for RepetitionPolicy {
    fn default() -> Self {
        Self {
            consecutive: 3,
            similarity: 0.85,
            lookback: 4,
            window_ms: 900_000,
        }
    }
}

/// Comparable form of a model-authored message.
pub(crate) fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(COMPARED_CHARS * 4));
    let mut chars = text.chars().peekable();
    let mut in_tag = false;
    let mut pending_space = false;
    let mut count = 0;
    while let Some(c) = chars.next() {
        // Markup tags (an HTML rendering or a machine envelope) are layout.
        if c == '<' && chars.peek().is_some_and(|n| n.is_alphabetic() || *n == '/') {
            in_tag = true;
            continue;
        }
        if in_tag {
            if c == '>' {
                in_tag = false;
                pending_space = true;
            }
            continue;
        }
        if c.is_numeric() {
            // A number, a clock time or a date reads as one placeholder.
            while chars
                .peek()
                .is_some_and(|n| n.is_numeric() || matches!(n, ':' | '.' | ',' | '/' | '-'))
            {
                chars.next();
            }
            if pending_space && !out.is_empty() {
                out.push(' ');
                count += 1;
            }
            pending_space = false;
            out.push('0');
            count += 1;
        } else if c.is_alphanumeric() {
            if pending_space && !out.is_empty() {
                out.push(' ');
                count += 1;
            }
            pending_space = false;
            for lower in c.to_lowercase() {
                out.push(lower);
                count += 1;
            }
        } else {
            // Whitespace, punctuation, markdown and emoji separate words.
            pending_space = true;
        }
        if count >= COMPARED_CHARS {
            break;
        }
    }
    out
}

/// Similarity of two normalized texts in [0, 1]: one minus their character
/// edit distance divided by the longer length.
pub(crate) fn similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let a: Vec<char> = a.chars().take(COMPARED_CHARS).collect();
    let b: Vec<char> = b.chars().take(COMPARED_CHARS).collect();
    let longer = a.len().max(b.len());
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    let mut current = vec![0; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        current[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let substitution = previous[j] + usize::from(ca != cb);
            current[j + 1] = substitution.min(previous[j + 1] + 1).min(current[j] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    1.0 - previous[b.len()] as f64 / longer as f64
}

/// Whether two normalized texts are near-duplicates under `threshold`. The
/// length ratio bounds the similarity, so very different lengths skip the
/// edit distance.
pub(crate) fn near_duplicate(a: &str, b: &str, threshold: f64) -> bool {
    let (la, lb) = (a.chars().count(), b.chars().count());
    let (short, long) = (
        la.min(lb).min(COMPARED_CHARS),
        la.max(lb).min(COMPARED_CHARS),
    );
    if long == 0 {
        return true;
    }
    if (short as f64) / (long as f64) < threshold {
        return false;
    }
    similarity(a, b) >= threshold
}

/// The streak a new output continues. `previous` holds the earlier outputs
/// since the last human input, newest first, as (normalized text, streak).
/// A new output near-duplicating any of the last `lookback` ones extends the
/// newest streak by one; otherwise it starts a new streak of one. Rotating
/// between a few phrasings therefore still counts as one repetition.
pub(crate) fn next_streak(
    previous: &[(String, i64)],
    normalized: &str,
    policy: &RepetitionPolicy,
) -> (i64, bool) {
    let similar = previous
        .iter()
        .take(policy.lookback.max(1))
        .any(|(text, _)| near_duplicate(text, normalized, policy.similarity));
    match previous.first() {
        Some((_, streak)) if similar => (streak + 1, true),
        _ => (1, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_ignores_case_spacing_punctuation_markdown_digits_and_times() {
        assert_eq!(
            normalize("**Still waiting** for your   message!!\n\n_Nothing_ is running."),
            "still waiting for your message nothing is running"
        );
        assert_eq!(
            normalize("Checked at 14:38:40 on 2026-12-08: 4 of 18 done."),
            normalize("Checked at 09:01:02 on 2026-12-09: 17 of 18 done.")
        );
        assert_eq!(normalize("<b>Hola</b> <i>mundo</i>"), "hola mundo");
        assert_eq!(normalize("`code` > quote — dash"), "code quote dash");
        // Every script keeps its letters; only case folds.
        assert_eq!(normalize("ПРИВЕТ, Мир!"), "привет мир");
        assert_eq!(normalize("待っています。"), "待っています");
        assert_eq!(normalize("   "), "");
    }

    #[test]
    fn similarity_is_a_bounded_edit_ratio() {
        assert_eq!(similarity("abc", "abc"), 1.0);
        assert_eq!(similarity("", "abc"), 0.0);
        assert!((similarity("kitten", "sitting") - (1.0 - 3.0 / 7.0)).abs() < 1e-9);
        assert!(near_duplicate("", "", 0.85));
        assert!(!near_duplicate(
            "short",
            "a much longer text than short",
            0.85
        ));
    }

    /// Paraphrased from the 2026-12-08 loop: a blocked goal answered in a few
    /// rotating phrasings, every few seconds, with no human message between.
    const LOOP: [&str; 6] = [
        "Still waiting for your message and nothing is running. What is left depends on a message from you, other people or the freeze being lifted.",
        "No news: you have not written and nothing is running. The goal is still open, and what is left depends on a message from you, other people or the freeze being lifted.",
        "Still waiting for your message. Nothing is running and what is left depends on a message from you, other people or the freeze being lifted.",
        "Still waiting for your message and nothing is running. What is left depends on a message from you, other people or you lifting the freeze.",
        "Still waiting for your message.",
        "Still waiting for your message.",
    ];

    fn streaks(order: &[usize]) -> Vec<i64> {
        let policy = RepetitionPolicy::default();
        let mut previous: Vec<(String, i64)> = Vec::new();
        let mut streaks = Vec::new();
        for index in order {
            let normalized = normalize(LOOP[*index]);
            let (streak, _) = next_streak(&previous, &normalized, &policy);
            streaks.push(streak);
            previous.insert(0, (normalized, streak));
        }
        streaks
    }

    #[test]
    fn rotating_phrasings_of_one_wait_trip_at_the_third_output() {
        // Three close phrasings in a row: the third trips.
        assert_eq!(streaks(&[0, 3, 2]), vec![1, 2, 3]);
        // A looser rewording only delays it: the rotation still trips.
        assert_eq!(streaks(&[0, 1, 2, 3]), vec![1, 1, 2, 3]);
        // The short form repeated verbatim trips on its own.
        assert_eq!(streaks(&[4, 5, 4]), vec![1, 2, 3]);
    }

    #[test]
    fn distinct_progress_reports_never_build_a_streak() {
        let policy = RepetitionPolicy::default();
        let replies = [
            "The build finished and all tests pass. I am opening the pull request now.",
            "The pull request is open; continuous integration is running the Linux job first.",
            "Linux passed. The macOS job failed on a missing toolchain component, fixing it.",
            "Both jobs are green after installing the component. Ready for review.",
            "Received 4 of 18.",
            "Received 5 of 18.",
        ];
        let mut previous: Vec<(String, i64)> = Vec::new();
        let mut longest = 0;
        for text in replies.iter().take(4) {
            let normalized = normalize(text);
            let (streak, _) = next_streak(&previous, &normalized, &policy);
            longest = longest.max(streak);
            previous.insert(0, (normalized, streak));
        }
        assert_eq!(longest, 1);
        // Counters are digits: identical acknowledgements do repeat. Whether
        // they count is the caller's choice (each answers a new human input).
        let a = normalize(replies[4]);
        let b = normalize(replies[5]);
        assert_eq!(a, b);
    }

    #[test]
    fn a_streak_continues_only_while_outputs_stay_similar() {
        let policy = RepetitionPolicy::default();
        let wait = normalize(LOOP[4]);
        let other = normalize("Here is the complete migration plan with five concrete steps.");
        let (first, _) = next_streak(&[], &wait, &policy);
        assert_eq!(first, 1);
        let (second, similar) = next_streak(&[(wait.clone(), 1)], &wait, &policy);
        assert_eq!((second, similar), (2, true));
        let (reset, similar) = next_streak(&[(wait.clone(), 2)], &other, &policy);
        assert_eq!((reset, similar), (1, false));
        // Outside the lookback window an old phrasing no longer counts.
        let narrow = RepetitionPolicy {
            lookback: 1,
            ..policy
        };
        let (fresh, _) = next_streak(&[(other.clone(), 1), (wait.clone(), 2)], &wait, &narrow);
        assert_eq!(fresh, 1);
    }
}
