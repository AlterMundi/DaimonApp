//! `--check-config` of the ACP adapter checks what the worker opens with
//! (the second review of #1846, finding 4): a family of the model registry is
//! resolved to its concrete model before the profile's own check, as the
//! launch resolves it (`Kit::choose_model`).

use std::process::Command;

fn check(
    registry: &std::path::Path,
    state: &std::path::Path,
    model: &str,
    effort: &str,
) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_daimon-acp-adapter"))
        .args(["--profile", "antigravity", "--state-dir"])
        .arg(state)
        .arg("--option")
        .arg(format!("model-registry={}", registry.display()))
        .args(["--option", &format!("model={model}")])
        .args(["--option", &format!("effort={effort}")])
        .arg("--check-config")
        .env_clear()
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn a_registry_family_is_checked_as_the_model_it_resolves_to() {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let registry = dir.path().join("registry.toml");
    std::fs::write(
        &registry,
        "schema = \"daimon.model-registry/v1\"\n\
         updated_at = \"2026-12-21T00:00:00Z\"\n\n\
         [families.\"google:probe\"]\n\
         harness = \"antigravity\"\n\
         model = \"gemini-4-neon-high\"\n",
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let state = dir.path().join("state");

    // The concrete model names effort high: low does not go with it.
    let (ok, why) = check(&registry, &state, "gemini-4-neon-high", "low");
    assert!(!ok, "the concrete pair was accepted");
    assert!(why.contains("names effort high"), "{why}");
    // The family that resolves to it is refused the same way.
    let (ok, why) = check(&registry, &state, "google:probe", "low");
    assert!(!ok, "the family passed where its concrete model fails");
    assert!(
        why.contains("gemini-4-neon-high names effort high"),
        "{why}"
    );
    // With the effort the model names, both pass.
    assert!(check(&registry, &state, "google:probe", "high").0);
}
