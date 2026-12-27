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

/// Two releases, `current` on the other one, whose program answers `says`.
fn between(dir: &Path, says: &str, record: &Value) -> Crossing {
    use std::os::unix::fs::PermissionsExt as _;
    for release in ["own", "other/bin"] {
        std::fs::create_dir_all(dir.join(release)).unwrap();
    }
    let program = dir.join("other/bin/daimon-entry");
    std::fs::write(&program, format!("#!/bin/sh\n{says}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("other", dir.join("current")).unwrap();
    let own = dir.canonicalize().unwrap().join("own");
    let mut this = Crossing {
        link: own.with_file_name("current"),
        record: own.with_file_name("release.json"),
        config: own.with_file_name("entry.json"),
        own,
        refused: Mutex::default(),
        serves: AtomicBool::new(false),
        next: Arc::default(),
    };
    let mut record = record.clone();
    if record["refused"].is_object() {
        record["refused"]["since"] = json!(this.current().unwrap().1);
    }
    std::fs::write(&this.record, record.to_string()).unwrap();
    this.refused = Mutex::new(read(&this.record).unwrap().refused);
    this
}

/// What the other release says of itself, once it does: nothing it says that
/// is no answer is a no.
#[test]
fn whether_the_other_release_serves_projects_is_its_own_word() {
    use daimon_core::Successor as _;
    let serves = |says: &str| {
        let dir = tempfile::tempdir().unwrap();
        let this = between(dir.path(), says, &json!({}));
        assert_eq!(this.serves_projects(), None, "it is not waited for");
        let until = Instant::now() + Duration::from_secs(20);
        while lock(&this.next).asks && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        this.serves_projects()
    };
    assert_eq!(serves(r#"echo '{"ok":true,"state":1}'"#), Some(false));
    assert_eq!(serves(r#"echo '{"ok":true,"state":2}'"#), Some(false));
    assert_eq!(serves(r#"echo '{"ok":true,"state":3}'"#), Some(true));
    // It does not read this Topic, which `start-topic` finds; it knows no projects.
    let refuses = r#"echo '{"ok":false,"state":1,"error":"x"}'; exit 1"#;
    assert_eq!(serves(refuses), Some(false));
    for none in [
        "exit 1",
        "echo Killed",
        r#"echo '{"state":"1"}'"#,
        "echo '{}'",
    ] {
        assert_eq!(serves(none), None, "{none}");
    }
}

/// The launcher of the earlier release writes that it was refused for open
/// work. This entry waits for that; a refusal for anything else stands.
#[test]
fn a_release_refused_for_open_work_of_projects_is_still_wanted() {
    use daimon_core::Successor as _;
    let why = format!(
        "own left it: open work; {}",
        crate::rollback::GOES_BACK_BY_ITSELF
    );
    let wanted = |why: &str| {
        let dir = tempfile::tempdir().unwrap();
        let refused = json!({"release": "other", "since": 0, "why": why});
        let record = json!({"opened": "own", "ran": "own", "refused": refused});
        let this = between(dir.path(), "exit 1", &record);
        assert!(!this.wanted());
        this.waits_for_projects().unwrap();
        let kept: Value = serde_json::from_slice(&std::fs::read(&this.record).unwrap()).unwrap();
        assert_eq!(kept.get("refused").is_none(), this.wanted());
        assert_eq!(kept["ran"], "own", "the rest of the record stays");
        this.wanted()
    };
    assert!(wanted(&why));
    assert!(!wanted("its session did not stay open"));
}

/// What `start-topic` left of a time when no release could take it: the alert
/// stays while this one is tried, and what was said until it is seen open,
/// also by one that had opened before.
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
    let said = |opened: &str| -> Record {
        serde_json::from_value(json!({ "opened": opened, "said": { "no": true } })).unwrap()
    };
    assert!(watched(&said("old"), "new") && watched(&said("new"), "new"));
    assert!(watched(&record("old", true, 1), "new") && !watched(&record("new", true, 1), "new"));
}
