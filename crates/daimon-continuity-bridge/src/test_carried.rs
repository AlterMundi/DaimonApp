//! The head the import gives a carried original, and taking it off on the
//! way back (`SabioAstra` on #1883): only the head exactly as written.

use serde_json::{Value, json};

#[test]
fn only_the_imports_own_head_is_taken_off() {
    let back = |t: &str| super::uncarried(&json!(t));
    for human in [true, false] {
        for when in ["on 2026-12-20 10:15 UTC", super::UNRECORDED_TIME] {
            let text = format!("{}\n\nare you there?", super::carried_head(when, human));
            assert_eq!(back(&text), json!("are you there?"), "{text}");
        }
    }
    // Words a person wrote that start the same way stay as written.
    for kept in [
        "[Carried over from the old engine: my own note]\n\nhi",
        "[Carried over from the old engine: written yesterday, before this session began, and not answered there.]\n\nhi",
        "[Carried over from the old engine: written on 2026-12-20 10:15 UTC, before this session began.]\n\nhi",
        "[Carried over from the old engine: written on 2026-12-20 10:15 UTC, before this session began, and not answered there.] hi",
        "plain words",
    ] {
        assert_eq!(back(kept), json!(kept), "{kept}");
    }
    assert_eq!(super::uncarried(&Value::Null), Value::Null);
}

#[test]
fn written_is_when_telegram_says_it_was_sent() {
    assert_eq!(
        super::telegram_date(&json!({"date": 1_797_085_806})),
        Some(1_797_085_806_000)
    );
    assert_eq!(super::telegram_date(&json!({"date": 0})), None);
    assert_eq!(super::telegram_date(&json!({})), None);
}
