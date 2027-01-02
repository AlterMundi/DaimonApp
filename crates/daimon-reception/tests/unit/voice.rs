use super::*;

#[test]
fn another_voice_is_never_taken_for_the_one_that_is_asked() {
    let one = |names: &[&str]| Reads {
        command: Vec::new(),
        voices: names
            .iter()
            .map(|n| ((*n).into(), Voice::Made("/r".into())))
            .collect(),
        voice: "local".into(),
        route: None,
        sample: "Hello".into(),
        timeout_seconds: 1,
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
    let has = r#"{"command": [], "voice": "cedar", "voices": {"cedar": "/c", "coral": {"made": "/o", "label": "Coral"}}}"#;
    let reads: Reads = serde_json::from_str(has).unwrap();
    let chose = |voice: &str, at| {
        let (voice, by) = (voice.to_owned(), "The tablet".to_owned());
        let one = Chosen { voice, by, at };
        one.keep(&reads, dir.path()).unwrap();
        assert_eq!(Chosen::of(dir.path()), Ok(Some(one)));
    };
    assert_eq!(
        reads.all().collect::<Vec<_>>(),
        [("cedar", "cedar"), ("coral", "Coral")]
    );
    let now = || Chosen::of(dir.path()).unwrap();
    for (at, (voice, one)) in [("coral", "coral"), ("gone", "cedar"), ("cedar", "cedar")]
        .into_iter()
        .enumerate()
    {
        chose(voice, i64::try_from(at).unwrap());
        assert_eq!(reads.reads(now().as_ref()), one);
        assert_eq!(reads.named(None, now().as_ref()), Some(one));
    }
    assert_eq!(reads.named(Some("coral"), now().as_ref()), Some("coral"));
    // what is not understood is not taken for nobody having chosen
    std::fs::write(dir.path().join(CHOSEN), "{}").unwrap();
    assert!(Chosen::of(dir.path()).is_err());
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
    let all = ["cedar", "coral"].map(|n| {
        (
            n.to_owned(),
            Voice::Made(puts(n, &json!({"voice": n}).to_string())),
        )
    });
    let route = puts("web", r#"{"voice": "coral"}"#);
    let reads = Reads {
        command: Vec::new(),
        voices: all.into(),
        voice: "cedar".into(),
        route: Some(route.clone()),
        sample: "Hello".into(),
        timeout_seconds: 1,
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
        serde_json::from_slice(&std::fs::read(dir.path().join(CHOSEN)).unwrap()).unwrap()
    };
    assert_eq!(
        kept(),
        json!({"voice": "cedar", "called": "cedar", "by": "The tablet", "at": 7})
    );
    for at in [50, 60] {
        let seen = reads.noticed(Some(dir.path()), at).unwrap().unwrap();
        assert_eq!((seen.at, seen.by_them()), (50, false));
        assert_eq!(
            kept(),
            json!({"voice": "", "called": "", "by": "", "at": 50})
        );
    }
    assert_eq!(reads.named(Some(OTHER), None), None);
    assert!(one("sage").keep(&reads, dir.path()).is_err());
    assert_eq!(now(), (OTHER.into(), None), "nothing was changed");
    one("coral").keep(&reads, dir.path()).unwrap();
    assert_eq!(now(), ("coral".into(), by));
}
