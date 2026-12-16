//! Shared table of answers the harness stopped early (#1637), run through
//! the obligation ledger by both entries: the disposition is the authored
//! answer's, and the status follows what is returned. For obligation `r1`
//! and instruction `i1`.

/// The answer as authored (none: no part at all), the kind of its ledger
/// event (none: nothing is returned) and the text the requester gets.
pub type Case = (
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);

/// The harness's reason in every case, and that it can continue.
pub const STOP: (&str, bool) = ("max_tokens", true);

pub const CASES: &[Case] = &[
    (
        Some(
            "Beta\n<daimon-result>{\"requests\":[\"r1\"],\"covered\":[\"other\"],\"completed\":[\"r1\"]}</daimon-result>",
        ),
        None,
        None,
    ),
    (
        Some(
            "Partly\n<daimon-result>{\"requests\":[\"r1\"],\"covered\":[\"i1\"],\"deferred\":[\"i1\"]}</daimon-result>",
        ),
        Some("progress"),
        Some(
            "Partly\n\n[This answer may be incomplete: the harness stopped it early (max_tokens). Ask the same conversation to continue.]",
        ),
    ),
    (
        Some(
            "Done\n<daimon-result>{\"requests\":[\"r1\"],\"covered\":[\"i1\"],\"completed\":[\"r1\"]}</daimon-result>",
        ),
        Some("completed"),
        Some(
            "Done\n\n[This answer may be incomplete: the harness stopped it early (max_tokens). Ask the same conversation to continue.]",
        ),
    ),
    (
        Some("Plain"),
        Some("final_unconfirmed"),
        Some(
            "Plain\n\n[This answer may be incomplete: the harness stopped it early (max_tokens). Ask the same conversation to continue.]",
        ),
    ),
    (
        None,
        Some("final_unconfirmed"),
        Some(
            "[No answer: the harness stopped before writing any text (max_tokens). Ask the same conversation to continue.]",
        ),
    ),
];
