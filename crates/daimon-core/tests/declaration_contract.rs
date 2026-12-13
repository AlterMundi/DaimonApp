//! The `<daimon-result>` contract in the core (cross-check item 8): the
//! shared table of cases, also run against the engine flag's ledger
//! (`crates/daimon-engine-flag/tests/crosscheck.rs`) and the test entry.

#[path = "common/declaration_cases.rs"]
mod cases;

use daimon_core::declaration::{Disposition, completes, disposition, split, strip};

#[test]
fn the_core_reads_every_shared_case_by_the_contract() {
    let requests: Vec<String> = cases::REQUESTS.iter().map(|s| (*s).to_string()).collect();
    for case in cases::CASES {
        let (visible, declaration) = split(case.text);
        assert_eq!(visible, case.visible, "{}: visible text", case.name);
        assert_eq!(
            strip(case.text),
            case.visible,
            "{}: stripped text",
            case.name
        );
        assert_eq!(declaration.is_some(), case.valid, "{}: validity", case.name);
        let kind = disposition(declaration.as_ref(), &cases::NAMES, &cases::REQUESTS);
        assert_eq!(
            kind.map(Disposition::as_str),
            case.disposition,
            "{}: disposition",
            case.name
        );
        // The bridge's rule: an instruction settles only on a valid,
        // covering, completed declaration.
        let settles = completes(&[case.text.to_string()], &cases::NAMES, &requests);
        assert_eq!(
            settles,
            case.disposition == Some("completed"),
            "{}: settles",
            case.name
        );
    }
}
