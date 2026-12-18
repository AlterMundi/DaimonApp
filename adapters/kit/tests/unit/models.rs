//! The model registry (#1613).

use super::*;

const HOST: &str = r#"
schema = "daimon.model-registry/v1"
[families."openai:sol"]
model = "gpt-6.3-sol"
match = '^gpt-(\d+(?:\.\d+)*)-sol$'
[families."qwen:max"]
model = "qwen9-max"
"#;

#[test]
fn a_family_an_older_member_and_a_pin() {
    let families = parse(HOST).unwrap();
    for (wanted, model) in [
        ("openai:sol", "gpt-6.3-sol"),
        ("qwen:max", "qwen9-max"),
        ("gpt-6.2-sol", "gpt-6.3-sol"),
        ("gpt-6.10-sol", "gpt-6.10-sol"),
        ("pin:gpt-6.2-sol", "gpt-6.2-sol"),
        ("opus", "opus"),
        ("qwen3:32b", "qwen3:32b"),
    ] {
        assert_eq!(find(&families, wanted).unwrap(), model, "{wanted}");
    }
    assert!(find(&families, "openai:terra").is_err());
    assert!(find(&families, "pin:bad model").is_err());
}

#[test]
fn the_host_is_over_the_release_family_by_family() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("registry.toml");
    let host = path.to_str();
    let of = |wanted| resolve(host, wanted).unwrap();
    let shipped = of("openai:sol");
    std::fs::write(&path, HOST).unwrap();
    assert_eq!(of("openai:sol"), "gpt-6.3-sol");
    assert!(of("anthropic:opus").starts_with("claude-opus-"));
    std::fs::write(&path, HOST.replace("^gpt", "gpt")).unwrap();
    assert_eq!(
        of("openai:sol"),
        shipped,
        "one that is not valid is as none"
    );
}
