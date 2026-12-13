//! Shared table of `<daimon-result>` cases (cross-check item 8), run
//! against every consumer of the contract: the core (`declaration::split`,
//! `strip`, `completes`), the engine flag's ledger (`declaration`,
//! `disposition`) and the test entry's emitter. Each case is evaluated for
//! an instruction named `in-1` (or its original `o-1`) that executes the
//! request `req-1`.

/// One answer and what every consumer must read from it.
pub struct Case {
    /// What the case shows.
    pub name: &'static str,
    /// The answer as the harness wrote it.
    pub text: &'static str,
    /// The text a person may see.
    pub visible: &'static str,
    /// Whether it carries a valid declaration (one that may credit work).
    pub valid: bool,
    /// Its disposition for `in-1` / `req-1` by its stored name; `None`
    /// when a valid declaration answers something else.
    pub disposition: Option<&'static str>,
}

/// The instruction's names.
pub const NAMES: [&str; 2] = ["in-1", "o-1"];
/// The requests it executes.
pub const REQUESTS: [&str; 1] = ["req-1"];

/// The table.
pub const CASES: &[Case] = &[
    Case {
        name: "a declared completion",
        text: "Done.\n<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"in-1\"],\"completed\":[\"req-1\"],\"deferred\":[]}</daimon-result>",
        visible: "Done.",
        valid: true,
        disposition: Some("completed"),
    },
    Case {
        name: "a completion covered by the request id, trailing blank lines",
        text: "Done.\n\n<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"req-1\"],\"completed\":[\"req-1\"]}</daimon-result>\n\n",
        visible: "Done.",
        valid: true,
        disposition: Some("completed"),
    },
    Case {
        name: "a deferred instruction is progress",
        text: "Not yet.\n<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"o-1\"],\"completed\":[],\"deferred\":[\"o-1\"]}</daimon-result>",
        visible: "Not yet.",
        valid: true,
        disposition: Some("progress"),
    },
    Case {
        name: "covered but not completed",
        text: "Partly.\n<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"in-1\"]}</daimon-result>",
        visible: "Partly.",
        valid: true,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "a declaration for another instruction returns nothing here",
        text: "Other.\n<daimon-result>{\"requests\":[\"req-9\"],\"covered\":[\"in-9\"],\"completed\":[\"req-9\"]}</daimon-result>",
        visible: "Other.",
        valid: true,
        disposition: None,
    },
    Case {
        name: "no declaration",
        text: "Plain answer",
        visible: "Plain answer",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "bad delimiter: a block glued to the text is hidden and credits nothing",
        text: "Done.<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"in-1\"],\"completed\":[\"req-1\"]}</daimon-result>",
        visible: "Done.",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "a glued block after a space, then blank lines",
        text: "Done. <daimon-result>not json</daimon-result>\n\n",
        visible: "Done.",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "only a block",
        text: "<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"in-1\"],\"completed\":[\"req-1\"]}</daimon-result>",
        visible: "",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "the block is not the answer's end",
        text: "Done.\n<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"in-1\"],\"completed\":[\"req-1\"]}</daimon-result>\nMore.",
        visible: "Done.\n<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"in-1\"],\"completed\":[\"req-1\"]}</daimon-result>\nMore.",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "an unknown field",
        text: "Done.\n<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"in-1\"],\"completed\":[\"req-1\"],\"recipient\":\"elsewhere\"}</daimon-result>",
        visible: "Done.",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "an empty answer",
        text: "\n<daimon-result>{\"requests\":[\"req-1\"],\"covered\":[\"in-1\"],\"completed\":[\"req-1\"]}</daimon-result>",
        visible: "",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "completed is not one of its requests",
        text: "Done.\n<daimon-result>{\"requests\":[\"req-2\"],\"covered\":[\"in-1\"],\"completed\":[\"req-1\"]}</daimon-result>",
        visible: "Done.",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "malformed JSON",
        text: "Done.\n<daimon-result>not json</daimon-result>",
        visible: "Done.",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "covered missing",
        text: "Done.\n<daimon-result>{\"requests\":[\"req-1\"],\"completed\":[\"req-1\"]}</daimon-result>",
        visible: "Done.",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "no request named",
        text: "Done.\n<daimon-result>{\"requests\":[],\"covered\":[\"in-1\"],\"completed\":[],\"deferred\":[]}</daimon-result>",
        visible: "Done.",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
    Case {
        name: "an empty id",
        text: "Done.\n<daimon-result>{\"requests\":[\"req-1\",\"\"],\"covered\":[\"in-1\"],\"completed\":[\"req-1\"]}</daimon-result>",
        visible: "Done.",
        valid: false,
        disposition: Some("final_unconfirmed"),
    },
];
