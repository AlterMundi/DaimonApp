//! The reference adapter passes the suite under every profile (M2 gate).
//! Build the adapter first: `cargo build -p daimon-adapter-reference`.

use daimon_conformance::{AdapterSpec, run_profile, sibling_executable};

const PROFILES: [&str; 10] = [
    "minimal",
    "rest",
    "steer",
    "steer-declines",
    "controller",
    "external-writer",
    "stop-hook",
    "native-goal",
    "end-worker",
    "journey",
];

#[test]
fn reference_adapter_passes_every_profile() {
    let program = sibling_executable("daimon-reference-adapter")
        .expect("build daimon-adapter-reference before this test");
    let spec = AdapterSpec {
        program,
        args: Vec::new(),
    };
    let mut failures = Vec::new();
    for profile in PROFILES {
        let results =
            run_profile(&spec, profile, std::env::var("CASE").ok().as_deref()).expect("descriptor");
        for r in results {
            eprintln!(
                "{:8} {:16} {:48} {:>6} ms",
                r.status, r.profile, r.case, r.ms
            );
            if r.status == "failed" {
                failures.push(format!(
                    "{} / {}: {}",
                    r.profile,
                    r.case,
                    r.detail.unwrap_or_default()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
