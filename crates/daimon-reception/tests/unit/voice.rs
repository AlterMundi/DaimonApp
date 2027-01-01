use super::*;

#[test]
fn another_voice_is_never_taken_for_the_one_that_is_asked() {
    let one = |names: &[&str]| Reads {
        command: Vec::new(),
        voices: names.iter().map(|n| ((*n).into(), "/r".into())).collect(),
        voice: "local".into(),
        timeout_seconds: 1,
    };
    let two = one(&["local", "openai"]);
    assert_eq!(two.named(None), Some("local"));
    assert_eq!(two.named(Some("openai")), Some("openai"));
    assert_eq!(two.named(Some("gemini")), None);
    assert_eq!(two.other("local"), Some("openai"));
    assert_eq!(one(&["local"]).other("local"), None);
}
