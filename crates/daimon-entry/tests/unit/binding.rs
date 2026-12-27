use super::*;
use serde_json::json;

#[test]
fn the_person_is_told_once_each_way_and_the_latest_verdict_counts() {
    let read = |body: Value| of(&json!({ "servers": [], "body": body })).unwrap();
    let ok = read(json!({ "state": "verified" }));
    let lost =
        read(json!({ "state": "verified", "now": { "state": "unverified", "reason": "r" } }));
    let back =
        read(json!({ "state": "unverified", "reason": "r", "now": { "state": "verified" } }));
    assert_eq!(of(&json!({ "servers": [] })), None, "no body selected");
    assert!(!ok.stale && lost.stale && back.stale);
    assert_eq!(lost.unverified.as_deref(), Some("r"));

    assert_eq!(notice(&ok, None, true), None);
    let (told, text) = notice(&lost, None, true).unwrap();
    assert!(text.contains("writes no memory") && text.contains("Operations has been told"));
    assert_eq!(notice(&lost, Some(told), true), None);
    let (again, text) = notice(&back, Some(told), true).unwrap();
    assert!(text.contains("can sign again"));
    assert_eq!(notice(&back, Some(again), true), None);
    assert!(
        !notice(&lost, Some(again), false)
            .unwrap()
            .1
            .contains("Operations")
    );
}
