use super::*;

#[test]
fn errors_end_turns_by_what_code_assist_said() {
    let u = json!({ "relay": "upstream", "status": 429, "reset": 5 });
    assert_eq!(
        classify("model unreachable: Error 429, Message: x", Some(&u)),
        End::Quota {
            reset: Some(5),
            worked: false
        }
    );
    assert_eq!(
        classify("model unreachable: Error 429, Message: x", None),
        End::Quota {
            reset: None,
            worked: false
        }
    );
    assert_eq!(classify("Error 503, Message: overloaded", None), End::Busy);
    assert_eq!(classify("Error 401, Message: fake", None), End::Unavailable);
    assert!(matches!(classify("something else", None), End::Failed(_)));
}

#[test]
fn the_harness_limits_are_early_ends() {
    assert_eq!(early("STOP_REASON_UNSPECIFIED"), None);
    assert!(matches!(
        early("STOP_REASON_QUOTA_EXHAUSTED"),
        Some(End::Quota { .. })
    ));
    assert!(matches!(
        early("STOP_REASON_MAX_OUTPUT_TOKENS_EXCEEDED"),
        Some(End::Incomplete(EarlyStop {
            can_continue: true,
            ..
        }))
    ));
}

#[test]
fn new_ids_look_like_localharness_ids() {
    let (a, b) = (new_id(), new_id());
    assert_eq!(a.len(), 32);
    assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}
