use std::os::unix::fs::PermissionsExt as _;

use daimon_core::Successor as _;
use daimon_engine_flag::{FlagStore, PauseAsk};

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
        paused: OnceLock::new(),
        next: Arc::default(),
        says_within: Duration::from_secs(20),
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

/// Until `seconds` go by, what this one waits for.
fn waits_for(crossing: &Crossing, resumed: Option<Order>, what: impl Fn(Option<&str>) -> bool) {
    let by = Instant::now() + Duration::from_secs(20);
    loop {
        let waits = crossing.waits(resumed);
        if what(waits.as_deref()) {
            return;
        }
        assert!(Instant::now() < by, "{waits:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// While everything is paused it does not leave for a release that would go
/// on, nor for one that does not say; for one that reads the pause it does.
#[test]
fn it_stays_in_a_pause_that_the_other_release_does_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let topic = dir.path().join("topic");
    std::fs::create_dir(&topic).unwrap();
    let own = dir.path().join("core-own");
    let link = dir.path().join("current");
    let points = |to: &str, says: &str| {
        let bin = dir.path().join(to).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let program = bin.join("daimon-entry");
        std::fs::write(
            &program,
            format!("#!/bin/sh\necho asked >>\"$2.{to}\"\n{says}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(to, &link).unwrap();
    };
    let store = dir.path().join("flag.sqlite");
    let mut flag = FlagStore::open(&store).unwrap();
    let read = Arc::new(Flag(Mutex::new(FlagStore::open(&store).unwrap())));
    let mut crossing = Crossing {
        own,
        link: link.clone(),
        record: topic.join("release.json"),
        config: topic.join("entry.json"),
        refused: Mutex::default(),
        serves: AtomicBool::new(true),
        paused: OnceLock::new(),
        next: Arc::default(),
        says_within: Duration::from_secs(20),
    };
    crossing.reads_pause(read);
    points("core-old", r#"echo '{"ok": true, "state": 1}'"#);
    assert_eq!((crossing.wanted(), crossing.waits(None)), (true, None));

    let now = Timestamp::now().0;
    let stand = PauseAsk::Stand("100".into(), now + 600_000);
    flag.decide_pause((now, 1), &stand, now).unwrap();
    let held = |said: Option<&str>| {
        said.is_some_and(|w| w.starts_with("everything is paused until ") && w.contains("core-old"))
    };
    // From the first look on, before that release has answered.
    assert!(held(crossing.waits(None).as_deref()));
    let old = dir.path().join("topic/entry.json.core-old");
    while !old.exists() || lock(&crossing.next).state.is_none() {
        assert!(held(crossing.waits(None).as_deref()));
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(held(crossing.waits(None).as_deref()));
    assert_eq!(std::fs::read_to_string(&old).unwrap().lines().count(), 1);
    // The person took this conversation out of the pause.
    let asked = Order::telegram(Timestamp(now), 2);
    assert_eq!(crossing.waits(Some(asked)), None);

    points("core-new", r#"echo '{"ok": true, "state": 2}'"#);
    waits_for(&crossing, None, |w| w.is_none());
    points("core-mute", "exit 1");
    let mute = dir.path().join("topic/entry.json.core-mute");
    waits_for(&crossing, None, |w| w.is_some() && mute.exists());
    std::thread::sleep(Duration::from_millis(200));
    assert!(crossing.waits(None).is_some());

    // One that does not take this Topic says it all the same.
    points("core-new", r#"echo '{"ok": false, "state": 2}'; exit 1"#);
    waits_for(&crossing, None, |w| w.is_none());
    // One that never answers is ended, with what it started, and is not known.
    crossing.says_within = Duration::from_millis(500);
    points("core-stuck", "sleep 600 &\necho $! $$ >\"$2.pids\"\nwait");
    assert!(crossing.waits(None).is_some());
    let pids = dir.path().join("topic/entry.json.pids");
    let by = Instant::now() + Duration::from_secs(20);
    let gone = |pids: String| {
        let mut all = pids.split_whitespace().map(|p| format!("/proc/{p}/stat"));
        // A child of it may wait for whoever adopts it.
        all.all(|p| std::fs::read_to_string(p).map_or(true, |s| s.contains(") Z ")))
    };
    while !std::fs::read_to_string(&pids).is_ok_and(|p| p.contains(' ') && gone(p)) {
        assert!(Instant::now() < by, "it goes on");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        crossing
            .waits(None)
            .is_some_and(|w| w.contains("core-stuck"))
    );

    points("core-old", r#"echo '{"ok": true, "state": 1}'"#);
    assert!(held(crossing.waits(None).as_deref()));
    flag.decide_pause((now, 3), &PauseAsk::End, now + 1)
        .unwrap();
    assert_eq!(crossing.waits(None), None);
}

/// #2189: while a request made on something heard is open, whoever it is of, it
/// does not leave for a release that does not know that; with none, it does.
#[test]
fn a_request_made_on_something_heard_keeps_it_from_an_earlier_release() {
    for (says, known) in [(5, false), (6, true)] {
        let dir = tempfile::tempdir().unwrap();
        let says = format!("echo '{{\"ok\":true,\"state\":{says},\"error\":null}}'");
        let this = between(dir.path(), &says, &json!({}));
        let store = dir.path().join("flag.sqlite");
        let mut flag = FlagStore::open(&store).unwrap();
        this.reads_pause(Arc::new(Flag(Mutex::new(FlagStore::open(&store).unwrap()))));
        assert_eq!(this.waits(None), None);
        let from = daimon_engine_flag::ConversationKey::new("100:1");
        let request = daimon_engine_flag::Obligation {
            id: "direct:one".into(),
            requester: from.clone(),
            executor: daimon_engine_flag::ConversationKey::new("100:2"),
            instruction: "i".into(),
            author: json!({"on_heard": {"place": "kitchen", "microphone": "table", "at": 1}}),
            state: "open".into(),
            epoch: String::new(),
        };
        flag.register_obligation(&request, 1).unwrap();
        let holds =
            |w: Option<&str>| w.is_some_and(|w| w.contains("direct:one") && w.contains("other"));
        // Before that release has answered too.
        assert!(known || holds(this.waits(None).as_deref()));
        waits_for(&this, None, |w| {
            lock(&this.next).state.is_some() && holds(w) != known
        });
        assert_eq!(this.knows_heard(), Some(known));
        flag.withdraw(&from, None, 2).unwrap();
        assert_eq!(this.waits(None), None);
    }
}

/// A being that is only in the app never leaves for a release that cannot serve
/// one, by that release's own word; one on Telegram is not asked about.
#[test]
fn a_being_without_telegram_stays_when_the_other_release_cannot_serve_it() {
    let old = r#"echo '{"ok":false,"state":4,"incompatible":true,"error":"bad config: unknown field `app_home`, expected one of"}'; exit 1"#;
    // Its number says it, whatever else it says or does not.
    let null = r#"echo '{"ok":false,"state":4,"incompatible":true,"error":"bad config: invalid type: null, expected a string"}'; exit 1"#;
    let yes = r#"echo '{"ok":true,"state":4,"error":null}'"#;
    let new = r#"echo '{"ok":true,"state":5,"error":null}'"#;
    let busy = r#"echo '{"ok":false,"state":5,"incompatible":false,"error":"app_home is busy"}'"#;
    let mute = "exit 1";
    let app = json!({"app_home": "100:1"});
    let on = |says: &str, config: &Value| {
        let dir = tempfile::tempdir().unwrap();
        let this = between(dir.path(), says, &json!({}));
        std::fs::write(&this.config, config.to_string()).unwrap();
        (dir, this)
    };
    let (_dir, this) = on(old, &app);
    // Before it has answered too.
    assert!((this.waits(None)).is_some_and(|w| w.contains("has not said yet")));
    let no = "this being has no Telegram, and other cannot serve a being without it: it stays on this release";
    waits_for(&this, None, |w| w == Some(no));
    for says in [null, yes] {
        let (_dir, this) = on(says, &app);
        waits_for(&this, None, |w| w == Some(no));
    }
    let (_dir, this) = on(mute, &app);
    waits_for(&this, None, |_| lock(&this.next).asked.is_some());
    assert!(this.waits(None).is_some());
    for says in [new, busy] {
        let (_dir, this) = on(says, &app);
        waits_for(&this, None, |w| w.is_none());
    }
    for home in [json!({}), json!({"app_home": null})] {
        let (_dir, this) = on(old, &home);
        assert_eq!(this.waits(None), None, "{home}");
    }
}

/// What the start-topic of an earlier release wrote in a pause is no word on
/// the release; what it wrote for anything else stays.
#[test]
fn a_release_given_up_for_a_pause_is_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let record = dir.path().join("release.json");
    let paused = "core-new left what core-old cannot take: everything is paused until 2026-12-27 21:00 UTC: wait for it, or the person sends /resume all";
    for (why, back) in [
        (paused.to_string(), true),
        (format!("{paused}; remove `x`"), false),
        ("it did not stay open in 3 tries".to_string(), false),
    ] {
        let refused = json!({ "release": "core-old", "since": 7, "why": why });
        let kept = json!({ "opened": "core-new", "ran": "core-new", "refused": refused });
        std::fs::write(&record, kept.to_string()).unwrap();
        assert_eq!(super::refused(&record).unwrap().is_none(), back, "{why}");
        let mut left = kept.clone();
        if back {
            left.as_object_mut().unwrap().remove("refused");
        }
        let now: Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        assert_eq!(now, left);
    }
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
