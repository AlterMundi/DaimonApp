use super::*;

/// Sees `stands` once a second for so long, from second `from` on; what it
/// said first other than "tried", and when.
fn sees(trial: &mut Trial, from: u64, seconds: u64, stands: impl Fn(u64) -> Stands) -> (u64, Seen) {
    for s in from..from + seconds {
        let at = trial.began + Duration::from_secs(s);
        let seen = trial.sees(stands(s), Timestamp(s * 1000), at);
        if seen != Seen::Tried {
            return (s, seen);
        }
    }
    (from + seconds, Seen::Tried)
}

fn since(s: u64) -> Stands {
    Stands::Since(Timestamp(s * 1000))
}

#[test]
fn a_session_that_stays_open_opened() {
    let mut t = Trial::new(Instant::now());
    assert_eq!(sees(&mut t, 0, 4, |_| Stands::Opens), (4, Seen::Tried));
    assert_eq!(sees(&mut t, 4, 60, |_| since(4)), (24, Seen::Opened));
    let mut t = Trial::new(Instant::now());
    assert_eq!(sees(&mut t, 0, 60, |_| Stands::Alone), (20, Seen::Opened));
}

/// The limit is of the opening: one that opened late, or whose worker was
/// renewed just then, may have a turn at work.
#[test]
fn the_limit_never_ends_an_open_session() {
    let limit = OPENS_WITHIN.as_secs();
    let mut t = Trial::new(Instant::now());
    let late = limit - 5;
    assert_eq!(
        sees(&mut t, 0, late, |_| Stands::Opens),
        (late, Seen::Tried)
    );
    assert_eq!(
        sees(&mut t, late, 60, |_| since(late)),
        (late + 20, Seen::Opened)
    );
    let mut t = Trial::new(Instant::now());
    let (_, seen) = sees(&mut t, 0, limit + 1, |_| Stands::Opens);
    assert_eq!(seen, Seen::DidNot("its session did not open in time"));
}

/// Nor does a login that expired count, however long and however many times.
#[test]
fn what_is_of_the_account_is_not_of_the_release() {
    let mut t = Trial::new(Instant::now());
    let hours = |s: u64| match s % 60 {
        0 => Stands::Opens,
        _ => Stands::Account,
    };
    assert_eq!(sees(&mut t, 0, 7200, hours), (7200, Seen::Tried));
    assert_eq!(
        sees(&mut t, 7200, 60, |_| since(7200)),
        (7220, Seen::Opened)
    );
    let seen = t.sees(Stands::Fails, Timestamp(0), t.began);
    assert_eq!(seen, Seen::DidNot("its session does not open"));
}

/// An adapter that opens and ends, again and again, is one that did not: soon.
#[test]
fn a_session_that_does_not_stay_open_did_not() {
    let mut t = Trial::new(Instant::now());
    let dies = |s: u64| match s % 10 {
        0 => Stands::Opens,
        _ => since(s / 10 * 10 + 1),
    };
    let (at, seen) = sees(&mut t, 0, 300, dies);
    assert_eq!(
        (at, seen),
        (30, Seen::DidNot("its session does not stay open"))
    );
}

/// What `start-topic` left of a time when no release could take it: the alert
/// stays while this one is tried, and the person is told if they may have read
/// that it did not start.
#[test]
fn one_that_no_release_could_take_is_not_over_until_it_opens() {
    let record = |opened: &str, no: bool, times: u64| -> Record {
        let silent = json!({ "no": no, "why": "w", "at": 7, "times": times });
        serde_json::from_value(json!({ "opened": opened, "silent": silent })).unwrap()
    };
    let why = Some("w".to_string());
    assert_eq!(nobody(&record("old", true, 1), "new", true), why);
    assert_eq!(nobody(&record("new", true, 1), "new", true), None);
    assert_eq!(nobody(&record("old", false, 5), "new", true), None);
    assert_eq!(nobody(&record("old", false, 5), "new", false), why);
    assert_eq!(nobody(&record("old", false, 4), "new", false), None);
    assert_eq!(nobody(&Record::default(), "new", true), None);
    for (said, is) in [
        (json!({ "no": true }), true),
        (json!({ "no": "refused", "not known": "unknown" }), true),
        (json!({ "no": "refused" }), false),
        (json!({}), false),
    ] {
        let of = told(&json!({ "said": said, "at": 7 }));
        assert_eq!(of, is.then(|| "7".to_string()), "{said}");
    }
}
