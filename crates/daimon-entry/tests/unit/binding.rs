use super::*;
use serde_json::json;

fn body(report: &Value) -> Option<Body> {
    of(&json!({ "servers": [], "body": report }))
}

fn ok() -> Option<Body> {
    body(&json!({ "state": "verified" }))
}

fn lost() -> Option<Body> {
    body(&json!({ "state": "verified", "now": { "state": "unverified", "reason": "r" } }))
}

const GRACE: u64 = 900;

#[test]
fn the_latest_verdict_counts() {
    let back = json!({ "state": "unverified", "reason": "r", "now": { "state": "verified" } });
    let (ok, back, lost) = (ok().unwrap(), body(&back).unwrap(), lost().unwrap());
    assert_eq!(of(&json!({ "servers": [] })), None, "no body selected");
    assert!(!ok.stale && lost.stale && back.stale);
    assert_eq!(lost.unverified.as_deref(), Some("r"));
    assert_eq!((ok.unverified, back.unverified), (None, None));
}

/// After a start of the machine every body is unverified for some minutes.
#[test]
fn a_loss_is_told_to_operations_only_once_it_lasts() {
    let mut k = Known::default();
    let mut at = |b, open, now| {
        k.hears(b, now);
        k.failing(open, now, GRACE)
    };
    assert_eq!(at(lost(), None, 1_000), None);
    assert_eq!(at(lost(), None, 1_899), None);
    assert_eq!(at(ok(), None, 1_900), None, "it came back in time");
    assert_eq!(at(lost(), None, 2_000), None, "the time counts anew");
    assert_eq!(at(None, None, 2_100), None, "its harness ended");
    assert_eq!(at(None, None, 2_900).as_deref(), Some("r"));
    assert_eq!(at(ok(), Some("r"), 2_902), None);
    // An entry that starts with the episode open does not close and open it.
    let mut again = Known::default();
    assert_eq!(again.failing(Some("r"), 9, GRACE).as_deref(), Some("r"));
    again.hears(lost(), 10);
    assert_eq!(again.failing(Some("r"), 11, GRACE).as_deref(), Some("r"));
}

/// 27/12/2026: two alerts stayed open four minutes after the body was back,
/// until their harness opened again.
#[test]
fn it_is_known_to_be_back_with_no_harness_running() {
    let mut k = Known::default();
    k.hears(lost(), 1_000);
    // The adapter said that it is back, and was started again before anybody
    // else looked.
    k.hears(ok(), 2_000);
    k.hears(None, 2_100);
    assert_eq!(k.failing(Some("r"), 2_200, GRACE), None);
    assert!(!k.asks(2_200), "it is known");

    // Its harness ended while it was lost: the adapter is asked.
    k.hears(lost(), 3_000);
    assert!(k.asks(3_000) && !k.asks(3_001));
    assert!(k.asks(3_000 + ASKED_EVERY));
    k.is(ok().as_ref(), 40_000);
    k.hears(lost(), 40_001); // what the ended harness reported last
    assert_eq!(k.stands(), Stands::Verified);
    assert_eq!(k.failing(Some("r"), 40_002, GRACE), None);
    assert!(!k.asks(90_000));

    let mut none = Known::default();
    assert!(none.asks(1));
    none.is(None, 1);
    assert!(!none.asks(90_000) && none.stands() == Stands::Without);
}

#[test]
fn the_person_is_told_only_where_they_write_once_and_only_there_that_it_is_back() {
    let mut k = Known::default();
    k.hears(lost(), 1_000);
    let nobody = |_| false;
    assert_eq!(k.notice(None, GRACE, nobody), None);
    let (told, text) = k.notice(None, GRACE, |since| since == 1_900).unwrap();
    assert!(text.contains("no puedo guardar") && text.contains("I cannot keep"));
    assert_eq!(k.notice(Some(told), GRACE, |_| true), None, "once");
    k.hears(ok(), 5_000);
    assert_eq!(
        k.notice(None, GRACE, |_| true),
        None,
        "it was not told here"
    );
    let (again, _) = k.notice(Some(told), GRACE, nobody).unwrap();
    assert_eq!(k.notice(Some(again), GRACE, |_| true), None);
    k.hears(lost(), 6_000);
    assert!(
        k.notice(Some(again), GRACE, |_| true).is_some(),
        "another loss"
    );
}
