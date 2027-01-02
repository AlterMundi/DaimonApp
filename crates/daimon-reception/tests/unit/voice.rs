use super::*;

#[test]
fn another_voice_is_never_taken_for_the_one_that_is_asked() {
    let one = |names: &[&str]| Reads {
        command: Vec::new(),
        voices: names.iter().map(|n| ((*n).into(), "/r".into())).collect(),
        voice: "local".into(),
        timeout_seconds: 1,
        more: Voices::default(),
    };
    let two = one(&["local", "openai"]);
    assert_eq!(two.named(None, None), Some("local"));
    assert_eq!(two.named(Some("openai"), None), Some("openai"));
    assert_eq!(two.named(Some("gemini"), None), None);
    assert_eq!(two.other("local"), Some("openai"));
    assert_eq!(one(&["local"]).other("local"), None);
}

#[test]
fn the_one_that_the_person_chose_reads_while_the_home_has_it() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(Chosen::of(dir.path()), Ok(None));
    let has = r#"{"command": [], "voice": "cedar", "voices": {"cedar": "/c", "coral": "/o", "gone": "/g"}}"#;
    let mut reads: Reads = serde_json::from_str(has).unwrap();
    let beside = dir.path().join(VOICES);
    let config = dir.path().join("door.json");
    reads.beside(&config).unwrap();
    std::fs::write(&beside, r#"{"labels": {"sage": "Sage"}}"#).unwrap();
    assert!(reads.beside(&config).is_err(), "there is no such voice");
    std::fs::write(&beside, r#"{"labels": {"coral": "Coral"}}"#).unwrap();
    reads.beside(&config).unwrap();
    let chose = |voice: &str, at| {
        let (voice, by) = (voice.to_owned(), "The tablet".to_owned());
        let web = None;
        let one = Chosen { voice, by, at, web };
        let one = one.keep(&reads, dir.path()).unwrap();
        assert_eq!(Chosen::of(dir.path()), Ok(Some(one)));
    };
    // one that the home had then, and has no more
    let mut less = reads.clone();
    less.voices.remove("gone");
    assert_eq!(
        reads.all().collect::<Vec<_>>(),
        [("cedar", "cedar"), ("coral", "Coral"), ("gone", "gone")]
    );
    let now = || Chosen::of(dir.path()).unwrap();
    for (at, (voice, one)) in [("coral", "coral"), ("gone", "cedar"), ("cedar", "cedar")]
        .into_iter()
        .enumerate()
    {
        chose(voice, i64::try_from(at).unwrap());
        assert_eq!(less.reads(now().as_ref()), one);
        assert_eq!(less.named(None, now().as_ref()), Some(one));
    }
    assert_eq!(reads.named(Some("coral"), now().as_ref()), Some("coral"));
    // what is not understood is not taken for nobody having chosen
    for wrong in ["{}", "not it"] {
        std::fs::write(dir.path().join(CHOSEN), wrong).unwrap();
        assert!(matches!(Chosen::of(dir.path()), Err(Unknown::Now(_))));
    }
}

/// The web of the home reads with a file: that one is the choice, whoever changes it.
#[test]
fn what_the_web_reads_with_is_the_same_choice() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let puts = |name: &str, what: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, what).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path
    };
    let all = ["cedar", "coral"].map(|n| (n.to_owned(), puts(n, &json!({"voice": n}).to_string())));
    let route = puts("web", r#"{"voice": "coral"}"#);
    let reads = Reads {
        command: Vec::new(),
        voices: all.into(),
        voice: "cedar".into(),
        timeout_seconds: 1,
        more: Voices {
            route: Some(route.clone()),
            ..Voices::default()
        },
    };
    let now = || {
        let chosen = reads.chosen(Some(dir.path())).unwrap().unwrap();
        let by = chosen.by_them().then(|| chosen.by.clone());
        (reads.named(None, Some(&chosen)).unwrap().to_owned(), by)
    };
    let by = Some("The tablet".to_owned());
    assert_eq!(now(), ("coral".into(), None), "as it was put by hand");
    let one = |voice: &str| Chosen {
        voice: voice.into(),
        by: "The tablet".into(),
        at: 7,
        web: None,
    };
    one("cedar").keep(&reads, dir.path()).unwrap();
    assert_eq!(now(), ("cedar".into(), by.clone()));
    let web: Value = serde_json::from_slice(&std::fs::read(&route).unwrap()).unwrap();
    assert_eq!(web, json!({"voice": "cedar"}));
    // by hand again, to one of them and to another that nobody can choose
    puts("web", r#"{ "voice": "coral" }"#);
    assert_eq!(now(), ("coral".into(), None));
    puts("web", r#"{"voice": "sage"}"#);
    assert_eq!(now(), (OTHER.into(), None), "it reads with that file");
    // it is written down once, for who tells the daimon how it sounds
    let kept = || -> Value {
        let kept = std::fs::read(dir.path().join(CHOSEN)).unwrap();
        let mut kept: Value = serde_json::from_slice(&kept).unwrap();
        assert!(kept["web"].take().is_string());
        kept
    };
    assert_eq!(
        kept(),
        json!({"voice": "cedar", "called": "cedar", "by": "The tablet", "at": 7, "web": null})
    );
    for at in [50, 60] {
        let seen = reads.noticed(Some(dir.path()), at).unwrap().unwrap();
        assert_eq!((seen.at, seen.by_them()), (50, false));
        assert_eq!(
            kept(),
            json!({"voice": "", "called": "", "by": "", "at": 50, "web": null})
        );
    }
    assert_eq!(reads.named(Some(OTHER), None), None);
    assert!(one("sage").keep(&reads, dir.path()).is_err());
    assert_eq!(now(), (OTHER.into(), None), "nothing was changed");
    one("coral").keep(&reads, dir.path()).unwrap();
    assert_eq!(now(), ("coral".into(), by));
}

/// The web has another provider apart, and does not start if its file says it: the
/// person hears the one that they chose in the apps, and the web goes on with its own.
#[test]
fn one_of_another_provider_is_never_put_where_the_web_reads() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let puts = |name: &str, provider: &str, voice: &str| {
        let (path, what) = (
            dir.path().join(name),
            json!({"provider": provider, "voice": voice}),
        );
        std::fs::write(&path, what.to_string()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        path
    };
    let (own, other) = ("local-command", "openai-realtime");
    let route = puts("web", own, "deep");
    let all = [("deep", own), ("high", own), ("coral", other)];
    let reads = Reads {
        command: Vec::new(),
        voices: (all.iter())
            .map(|(name, by)| ((*name).to_owned(), puts(name, by, name)))
            .collect(),
        voice: "deep".into(),
        timeout_seconds: 1,
        more: Voices {
            route: Some(route.clone()),
            ..Voices::default()
        },
    };
    let now = || reads.chosen(Some(dir.path()));
    let web = || read(&route).unwrap()["voice"].as_str().unwrap().to_owned();
    for (voice, its) in [
        ("coral", "deep"),
        ("high", "high"),
        ("coral", "high"),
        ("deep", "deep"),
    ] {
        let one = Chosen {
            voice: voice.into(),
            by: "The tablet".into(),
            at: 7,
            web: None,
        };
        let one = one.keep(&reads, dir.path()).unwrap();
        assert_eq!(now(), Ok(Some(one)), "{voice}");
        assert_eq!(web(), its, "{voice}");
    }
    // where what the web reads with cannot be used, no other one is taken for theirs
    std::fs::write(&route, "not it").unwrap();
    assert!(matches!(now(), Err(Unknown::Now(_))));
    // by hand after that, it is who changed it who chose
    puts("web", own, "high");
    assert_eq!(now().unwrap().unwrap().voice, "high");
}
