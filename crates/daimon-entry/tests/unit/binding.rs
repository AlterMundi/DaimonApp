use super::*;
use serde_json::json;

fn body(report: &Value) -> Option<Body> {
    of(&json!({ "servers": [], "body": report }))
}

fn is(state: &str) -> Value {
    let report = |body: Value| json!({ "servers": [], "body": body });
    match state {
        "ok" => report(json!({ "state": "verified" })),
        "lost" => report(json!({ "state": "verified",
            "now": { "state": "unverified", "reason": "r" } })),
        _ => json!({ "servers": [] }),
    }
}

/// A harness that runs, and what it reported.
fn runs(state: &str) -> Seen {
    Seen {
        started: Some(std::time::UNIX_EPOCH),
        serves: true,
        report: Some(is(state)),
    }
}

/// The same one, once it ended.
fn ended(state: &str) -> Seen {
    Seen {
        serves: false,
        ..runs(state)
    }
}

const GRACE: u64 = 900;

#[test]
fn the_latest_verdict_counts() {
    let back = json!({ "state": "unverified", "reason": "r", "now": { "state": "verified" } });
    let [ok, lost] = ["ok", "lost"].map(|b| of(&is(b)).unwrap());
    let back = body(&back).unwrap();
    assert_eq!(of(&is("none")), None, "no body selected");
    assert!(!ok.stale && lost.stale && back.stale);
    assert_eq!(lost.unverified.as_deref(), Some("r"));
    assert_eq!((ok.unverified, back.unverified), (None, None));
}

/// After a start of the machine every body is unverified for some minutes.
#[test]
fn a_loss_is_told_to_operations_only_once_it_lasts() {
    let mut k = Known::default();
    let mut at = |seen: Seen, open, now| {
        k.hears(&seen, now);
        k.failing(open, now, GRACE)
    };
    assert_eq!(at(runs("lost"), None, 1_000), None);
    assert_eq!(at(runs("lost"), None, 1_899), None);
    assert_eq!(at(runs("ok"), None, 1_900), None, "it came back in time");
    assert_eq!(at(runs("lost"), None, 2_000), None, "the time counts anew");
    assert_eq!(at(ended("lost"), None, 2_100), None, "its harness ended");
    assert_eq!(at(ended("lost"), None, 2_900).as_deref(), Some("r"));
    assert_eq!(at(runs("ok"), Some("r"), 2_902), None);
    // An entry that starts with the episode open does not close and open it.
    let mut again = Known::default();
    assert_eq!(again.failing(Some("r"), 9, GRACE).as_deref(), Some("r"));
    again.hears(&runs("lost"), 10);
    assert_eq!(again.failing(Some("r"), 11, GRACE).as_deref(), Some("r"));
}

/// 27/12/2026: two alerts stayed open four minutes after the body was back,
/// until their harness opened again.
#[test]
fn it_is_known_to_be_back_with_no_harness_running() {
    let (mut k, seen) = (Known::default(), ended("lost"));
    k.hears(&runs("lost"), 1_000);
    k.hears(&seen, 3_000);
    assert!(k.asks(&seen, 3_000) && !k.asks(&seen, 3_001));
    assert!(k.asks(&seen, 3_000 + ASKED_EVERY));
    k.answered(&seen, &seen, of(&is("ok")).as_ref(), 40_000);
    k.hears(&seen, 40_001); // what the ended harness reported last
    assert_eq!(k.stands(), Stands::Verified);
    assert_eq!(k.failing(Some("r"), 40_002, GRACE), None);
    assert!(!k.asks(&seen, 90_000));
}

/// `SabioAstra` r #2036-3: what the harness that runs reports counts. It is not
/// asked apart, and an answer that a start or a report overtook is nothing.
#[test]
fn the_harness_that_runs_says_how_its_body_stands() {
    let mut k = Known::default();
    let (lost, none) = (runs("lost"), ended("lost"));
    k.hears(&lost, 1_000);
    assert!(!k.asks(&lost, 1_000) && !k.asks(&lost, 90_000));
    // Asked with none running; one starts before the answer.
    let new = |report| Seen {
        started: Some(std::time::UNIX_EPOCH + Duration::from_secs(9)),
        report,
        ..runs("ok")
    };
    for (overtook, serves) in [
        (new(None), true),
        (new(None), false),
        (new(Some(is("lost"))), true),
    ] {
        let overtook = Seen { serves, ..overtook };
        assert!(matches!(k.stands(), Stands::Lost(1_000, _)));
        k.answered(&none, &overtook, of(&is("ok")).as_ref(), 2_000);
        assert!(matches!(k.stands(), Stands::Lost(1_000, _)), "{overtook:?}");
    }
    // The same report is still what it says.
    k.stands = Stands::Verified;
    k.hears(&lost, 3_000);
    k.hears(&lost, 3_002);
    assert_eq!(k.stands(), Stands::Lost(3_000, "r".into()));
    k.hears(&new(Some(is("ok"))), 4_000);
    assert_eq!(k.stands(), Stands::Verified);

    // An adapter that runs and reports nothing is asked, until it is known.
    let (mut k, silent) = (Known::default(), new(None));
    assert!(k.asks(&silent, 1));
    k.answered(&silent, &silent, None, 1);
    assert!(!k.asks(&silent, 90_000) && k.stands() == Stands::Without);
}

#[test]
fn the_person_is_told_only_where_they_write_once_and_only_there_that_it_is_back() {
    let mut k = Known::default();
    k.hears(&runs("lost"), 1_000);
    let nobody = |_| false;
    assert_eq!(k.notice(None, GRACE, nobody), None);
    let (told, text) = k.notice(None, GRACE, |since| since == 1_900).unwrap();
    assert!(text.contains("no puedo guardar") && text.contains("I cannot keep"));
    assert_eq!(k.notice(Some(told), GRACE, |_| true), None, "once");
    // That no body is selected any more is no sign that it can sign.
    k.hears(&runs("none"), 4_000);
    assert_eq!(k.stands(), Stands::Without);
    assert_eq!(k.notice(Some(told), GRACE, |_| true), None);
    k.hears(&runs("ok"), 5_000);
    let silent = k.notice(None, GRACE, |_| true);
    assert_eq!(silent, None, "it was not told here");
    let (again, _) = k.notice(Some(told), GRACE, nobody).unwrap();
    assert_eq!(k.notice(Some(again), GRACE, |_| true), None);
    k.hears(&runs("lost"), 6_000);
    let another = k.notice(Some(again), GRACE, |_| true);
    assert!(another.is_some(), "another loss");
}
