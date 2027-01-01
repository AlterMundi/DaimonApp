use super::*;
use daimon_core::model::{Delivery, ResolveAction};
use daimon_core::{CoreConfig, Store};
use std::path::Path;

const OF: &str = "100/-1001:8/";

fn ok<T, E: std::fmt::Debug>(r: Result<T, E>) -> T {
    r.unwrap_or_else(|e| panic!("{e:?}"))
}

fn sql(dir: &Path, sql: &str) {
    ok(ok(rusqlite::Connection::open(dir.join("core.sqlite"))).execute_batch(sql));
}

/// The core of `dir` as a start finds it, after it gave `sequence` ids.
fn core(dir: &Path, sequence: u64, at: u64) -> Core {
    let path = dir.join("core.sqlite");
    drop(ok(Store::open(&path)));
    let counter = format!("INSERT OR REPLACE INTO meta VALUES('counter','{sequence}')");
    sql(dir, &counter);
    let config = CoreConfig::default();
    ok(Core::open(ok(Store::open(&path)), config, Timestamp(at)))
}

fn ids(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(ToString::to_string).collect()
}

fn why(switch: &Switch) -> String {
    let health = switch.health();
    assert_eq!(health["ok"], false, "{health}");
    health["writes_nothing"].to_string()
}

fn observed(deliveries: &[Delivery]) -> Observation {
    Observation {
        projects: Vec::new(),
        conversations: Vec::new(),
        originals: Vec::new(),
        turns: Vec::new(),
        deliveries: deliveries.to_vec(),
        consultations: Vec::new(),
        goals: Vec::new(),
        holds: Vec::new(),
        topics: Vec::new(),
        reserved_attachment_bytes: 0,
    }
}

fn part(n: u64, turn: u64, original: u64, state: DeliveryState) -> Delivery {
    use daimon_core::ids::{DeliveryId, OriginalId, TurnId};
    use daimon_core::model::{Audience, DeliveryKind, ReturnAddress, Surface};
    Delivery {
        id: DeliveryId::new(format!("d-e{n:010}")),
        conversation: None,
        turn: Some(TurnId::new(format!("t-e{turn:010}"))),
        covers: vec![OriginalId::new(format!("o-e{original:010}"))],
        destination: ReturnAddress {
            surface: Surface::Telegram,
            conversation: "-1001:8".into(),
            message: None,
        },
        audience: Audience::Everyone,
        part: 0,
        parts: 1,
        kind: DeliveryKind::Answer,
        text: "World".into(),
        file: None,
        state,
        created_at: Timestamp(10),
        late: None,
        said: None,
        progress: None,
        quiet: false,
        speaks_to: None,
        cut: None,
        aloud: None,
    }
}

fn published() -> DeliveryState {
    DeliveryState::Published {
        message: None,
        at: Timestamp(12),
    }
}

/// The ids left of an observation.
fn kept(point: &Point, mut obs: Observation) -> Vec<String> {
    point.keep(&mut obs);
    let originals = obs.originals.into_iter().map(|o| o.id.0);
    originals
        .chain(obs.deliveries.into_iter().map(|d| d.id.0))
        .collect()
}

/// What was settled before is not told; what waited is, with the other parts
/// of its turn, also when a person settles it under its earlier date.
#[test]
fn what_was_open_is_told_with_its_whole_answer() {
    let old = part(3, 2, 1, published());
    let sent = part(6, 5, 4, published());
    let waits = part(7, 5, 4, DeliveryState::Pending);
    let point = Point::after(
        OF,
        7,
        &observed(&[old.clone(), sent.clone(), waits.clone()]),
    );
    assert_eq!(
        (point.first, &point.open),
        (8, &ids(&[&sent.id.0, &waits.id.0]))
    );
    let settled = Delivery {
        state: DeliveryState::Resolved {
            action: ResolveAction::Settled,
        },
        ..waits
    };
    let next = part(10, 9, 8, published());
    let told = [sent.id.0.clone(), settled.id.0.clone(), next.id.0.clone()];
    assert_eq!(kept(&point, observed(&[old, sent, settled, next])), told);
}

/// A topic that moved goes on from the old engine's counter, past ten digits:
/// what it gets since is told, and what was settled before is not.
#[test]
fn a_counter_past_ten_digits_tells_what_came_since() {
    const LAST: u64 = 978_035_931_648;
    let old = part(LAST, LAST - 1, LAST - 2, published());
    let point = Point::after(OF, LAST, &observed(std::slice::from_ref(&old)));
    let next = part(LAST + 3, LAST + 2, LAST + 1, published());
    let told = [next.id.0.clone()];
    assert_eq!(kept(&point, observed(&[old, next])), told);
}

/// The first start decides, by the core's sequence: a later start reads it,
/// whatever ids were given since and however the clock moved.
#[test]
fn the_point_is_decided_once_and_by_no_clock() {
    let dir = ok(tempfile::tempdir());
    let mut first = core(dir.path(), 7, 5000);
    let switch = Switch::open(&mut first, Timestamp(5000), OF);
    let point = switch.settle(&mut first, Timestamp(5000), Ok(ids(&[])));
    assert_eq!(point.as_ref().map(|p| p.first), Some(8));
    assert_eq!(switch.health(), json!({"ok": true, "first": 8}));
    drop(first);
    let mut later = core(dir.path(), 30, 1);
    let switch = Switch::open(&mut later, Timestamp(1), OF);
    // The app has rows by now, and that is no reason to doubt it.
    let told = Ok(ids(&["o-e0000000009"]));
    assert_eq!(switch.settle(&mut later, Timestamp(1), told), point);
}

/// A point the store refuses is kept as it was decided: nothing is written
/// until it is in the store, and then what came meanwhile is told.
#[test]
fn a_point_not_written_yet_holds_the_stream_and_loses_nothing() {
    let dir = ok(tempfile::tempdir());
    let mut core = core(dir.path(), 7, 1);
    sql(
        dir.path(),
        "CREATE TRIGGER no BEFORE INSERT ON meta WHEN NEW.key='mark:app-stream'
         BEGIN SELECT RAISE(ABORT,'no room'); END",
    );
    let switch = Switch::open(&mut core, Timestamp(1), OF);
    assert!(why(&switch).contains("not written yet"));
    assert_eq!(switch.settle(&mut core, Timestamp(2), Ok(ids(&[]))), None);
    assert!(why(&switch).contains("not written yet"));
    assert_eq!(ok(core.mark(MARK)), None);
    sql(dir.path(), "DROP TRIGGER no");
    let point = switch.settle(&mut core, Timestamp(3), Ok(ids(&[])));
    assert_eq!(point.map(|p| p.first), Some(8));
    assert!(ok(core.mark(MARK)).is_some());
}

/// The app's store away at the first start: the point is kept already, and
/// is the one used when it comes back, by this start or another.
#[test]
fn the_app_away_at_first_moves_nothing() {
    let dir = ok(tempfile::tempdir());
    let mut first = core(dir.path(), 7, 1);
    let switch = Switch::open(&mut first, Timestamp(1), OF);
    let away = Err("no such file".to_string());
    assert_eq!(switch.settle(&mut first, Timestamp(1), away), None);
    assert!(why(&switch).contains("no such file"));
    drop(first);
    let mut later = core(dir.path(), 30, 2);
    let switch = Switch::open(&mut later, Timestamp(2), OF);
    let point = switch.settle(&mut later, Timestamp(2), Ok(ids(&[])));
    assert_eq!(point.map(|p| p.first), Some(8));
}

/// The record gone while the app has rows is a loss, not a first activation:
/// nothing is written, at this start or the next, until an operator decides.
#[test]
fn a_lost_record_is_refused_until_an_operator_decides() {
    let dir = ok(tempfile::tempdir());
    let told = ids(&["o-e0000000012", "t-e0000000013"]);
    for _ in 0..2 {
        let mut core = core(dir.path(), 30, 1);
        let switch = Switch::open(&mut core, Timestamp(1), OF);
        for _ in 0..2 {
            let point = switch.settle(&mut core, Timestamp(1), Ok(told.clone()));
            assert_eq!(point, None);
        }
        assert!(why(&switch).contains("is lost"));
    }
    let mut core = core(dir.path(), 30, 1);
    let switch = Switch::open(&mut core, Timestamp(1), OF);
    let mut again = |told, here| switch.again(&mut core, Timestamp(1), told, here, "why".into());
    // Nothing to go on from, or rows this core never made.
    assert_eq!(again(ids(&[]), false).map_err(|e| e.0), Err(409));
    let strange = ids(&["o-e0000000031"]);
    assert_eq!(again(strange, false).map_err(|e| e.0), Err(409));
    assert_eq!(switch.health()["ok"], false);
    assert_eq!(again(told.clone(), false), Ok(14));
    let point = switch.settle(&mut core, Timestamp(1), Ok(told.clone()));
    assert_eq!(
        point.as_ref().map(|p| (p.first, &p.open)),
        Some((14, &told))
    );
    drop(core);
    let mut core = self::core(dir.path(), 31, 1);
    let next = Switch::open(&mut core, Timestamp(1), OF);
    assert_eq!(
        next.settle(&mut core, Timestamp(1), Ok(told.clone())),
        point
    );
    assert_eq!(
        next.again(&mut core, Timestamp(1), told, true, "why".into()),
        Ok(32)
    );
}

/// A record that is not a whole point of this conversation is never read as
/// "from the beginning".
#[test]
fn a_record_that_is_not_valid_is_refused() {
    let whole = json!({"of": OF, "first": 8, "open": [], "confirmed": true});
    let with = |key: &str, value: Value| {
        let mut record = whole.clone();
        record[key] = value;
        record.to_string()
    };
    let mut bad = vec![
        "{".into(),
        "{}".into(),
        r#"{"from":0}"#.into(),
        r#"{"of":"100/-1001:8/","first":8,"open":[]}"#.into(),
        r#"{"first":8,"open":[],"confirmed":true}"#.into(),
        with("first", json!(0)),
        with("first", json!(-1)),
        with("first", json!(32)),
        with("from", json!(0)),
    ];
    bad.push(String::new());
    for record in bad {
        let dir = ok(tempfile::tempdir());
        let mut core = core(dir.path(), 30, 1);
        ok(core.set_mark(Timestamp(1), MARK, record.clone()));
        let switch = Switch::open(&mut core, Timestamp(1), OF);
        let point = switch.settle(&mut core, Timestamp(1), Ok(ids(&[])));
        assert_eq!(point, None, "{record}");
        assert!(why(&switch).contains("not valid"), "{record}");
        assert_eq!(ok(core.mark(MARK)), Some(record));
        assert_eq!(
            switch.again(&mut core, Timestamp(1), ids(&[]), true, "why".into()),
            Ok(31)
        );
        assert_eq!(switch.health()["ok"], true);
    }
}

#[test]
fn starting_it_again_is_asked_whole() {
    assert_eq!(request(b"{}"), Ok(None));
    let asked = |again: &str| {
        request(
            json!({"again": again, "reason": " lost "})
                .to_string()
                .as_bytes(),
        )
    };
    assert_eq!(asked("here"), Ok(Some((true, "lost".into()))));
    assert_eq!(asked("after_last"), Ok(Some((false, "lost".into()))));
    for bad in [
        r#"{"again":"here"}"#,
        r#"{"again":"here","reason":" "}"#,
        r#"{"reason":"lost"}"#,
        r#"{"again":"zero","reason":"lost"}"#,
        r#"{"again":"here","reason":"lost","from":0}"#,
        "",
    ] {
        assert!(request(bad.as_bytes()).is_err(), "{bad}");
    }
    let config = "config.json".to_string();
    assert_eq!(cli(&[]), 2);
    assert_eq!(cli(&[config, "--again".into(), "here".into()]), 2);
}

/// The point of another conversation (a directory used again, or copied) is
/// not this one's, however whole it is; the operator's way out makes it so.
#[test]
fn the_point_of_another_conversation_is_refused() {
    let dir = ok(tempfile::tempdir());
    let mut first = core(dir.path(), 7, 1);
    let switch = Switch::open(&mut first, Timestamp(1), OF);
    let point = switch.settle(&mut first, Timestamp(1), Ok(ids(&[])));
    assert_eq!(point.map(|p| p.confirmed), Some(true));
    drop(first);
    for other in ["100/-1001:9/", "200/-1001:8/"] {
        let mut core = core(dir.path(), 30, 1);
        let switch = Switch::open(&mut core, Timestamp(1), other);
        assert!(why(&switch).contains("of another conversation: 100/-1001:8/"));
        assert_eq!(
            switch.settle(&mut core, Timestamp(1), Ok(ids(&[]))),
            None,
            "{other}"
        );
    }
    let mut core = core(dir.path(), 30, 1);
    let other = "100/-1001:9/";
    let switch = Switch::open(&mut core, Timestamp(1), other);
    let again = switch.again(&mut core, Timestamp(1), ids(&[]), true, "reused".into());
    assert_eq!(again, Ok(31));
    let kept = Switch::open(&mut core, Timestamp(1), other);
    assert_eq!(kept.health(), json!({"ok": true, "first": 31}));
}

/// The record that is not read is neither replaced nor taken for a first
/// activation: once it is read, it is the one there was.
#[test]
fn a_record_not_read_is_waited_for() {
    let dir = ok(tempfile::tempdir());
    let mut first = core(dir.path(), 7, 1);
    let switch = Switch::open(&mut first, Timestamp(1), OF);
    let point = switch.settle(&mut first, Timestamp(1), Ok(ids(&[])));
    drop(first);
    let mut core = core(dir.path(), 30, 1);
    let blob = "UPDATE meta SET value=CAST(value AS BLOB) WHERE key='mark:app-stream'";
    sql(dir.path(), blob);
    let switch = Switch::open(&mut core, Timestamp(1), OF);
    assert!(why(&switch).contains("is not read"));
    let told = || Ok(ids(&["o-e0000000009"]));
    assert_eq!(switch.settle(&mut core, Timestamp(1), told()), None);
    assert!(why(&switch).contains("is not read"));
    let text = "UPDATE meta SET value=CAST(value AS TEXT) WHERE key='mark:app-stream'";
    sql(dir.path(), text);
    assert_eq!(switch.settle(&mut core, Timestamp(1), told()), point);
    assert_eq!(switch.health(), json!({"ok": true, "first": 8}));
}

/// What the app's side lacks is said, and only while it does.
#[test]
fn health_says_what_the_rows_wait_for() {
    let dir = ok(tempfile::tempdir());
    let mut core = core(dir.path(), 7, 1);
    let switch = Switch::open(&mut core, Timestamp(1), OF);
    switch.settle(&mut core, Timestamp(1), Ok(ids(&[])));
    switch.waits(Some("waits: no session".into()));
    assert!(why(&switch).contains("no session"));
    switch.waits(None);
    assert_eq!(switch.health()["ok"], true);
}

/// From where the answers are told as this release tells them is decided at its
/// first start, also where the app had its stream before, and no later start,
/// nor an earlier release between two of them, moves it.
#[test]
fn where_the_answers_change_is_decided_once() {
    let dir = ok(tempfile::tempdir());
    let first = {
        let mut core = core(dir.path(), 7, 10);
        // the stream was there from before
        let point = Point::after(OF, 2, &observed(&[]));
        ok(point.save(&mut core, Timestamp(10)));
        let switch = Switch::open(&mut core, Timestamp(10), OF);
        assert_eq!(
            (switch.answers.first, switch.answers.told("d-e0000000007")),
            (8, false)
        );
        assert!(switch.answers.told("d-e0000000008"));
        switch.answers.clone()
    };
    let mut again = core(dir.path(), 30, 20);
    assert_eq!(Switch::open(&mut again, Timestamp(20), OF).answers, first);
    // one of another conversation, or that is not whole, is decided again
    let there = again.sequence() + 1;
    assert_eq!(
        Switch::open(&mut again, Timestamp(21), "100/-1001:9/")
            .answers
            .first,
        there
    );
}
