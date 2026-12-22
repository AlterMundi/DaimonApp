use super::*;

fn root(dir: &Path) -> PathBuf {
    let root = dir.canonicalize().unwrap().join("releases");
    for name in ["r1", "r2"] {
        std::fs::create_dir_all(root.join(name).join("bin")).unwrap();
    }
    point(&root, "r1");
    root
}

fn point(root: &Path, name: &str) {
    let new = root.join("new");
    std::os::unix::fs::symlink(name, &new).unwrap();
    std::fs::rename(new, root.join("current")).unwrap();
}

fn private(path: &Path, text: &str) {
    let _ = std::fs::remove_file(path);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut f| f.write_all(text.as_bytes()))
        .unwrap();
}

/// Only a start through `current` runs what that names next time.
#[test]
fn a_release_follows_only_when_it_was_started_through_current() {
    let dir = tempfile::tempdir().unwrap();
    let root = root(dir.path());
    let exe = root.join("r1/bin/daimon-entry");
    let of = |started: PathBuf| Release::of(&exe, &started);
    let through = of(root.join("current/bin/daimon-entry")).unwrap();
    assert!(through.follows);
    assert_eq!(through.name, "r1");
    assert_eq!(through.current().unwrap(), "r1");
    assert!(
        !of(exe.clone()).unwrap().follows,
        "its unit names a release"
    );
    let elsewhere = PathBuf::from("/other/current/bin/daimon-entry");
    assert!(!of(elsewhere).unwrap().follows);
    // A build directory is no release.
    let built = Path::new("/x/target/debug/daimon-entry");
    assert_eq!(Release::of(built, built), None);
    point(&root, "r2");
    assert_eq!(through.current().unwrap(), "r2");
}

/// The lists are the running release's by content, also after `current`
/// changed and after the owner edits them; the owner's file stays as it is.
#[test]
fn the_lists_stay_the_releases_own() {
    let dir = tempfile::tempdir().unwrap();
    let root = root(dir.path());
    let release = Release {
        root: root.clone(),
        name: "r1".into(),
        follows: true,
    };
    let source = dir.path().join("mcp.json");
    let list = |tool: &str| {
        format!(
            r#"{{"servers":[{{"name":"a","command":"{}/current/bin/{tool}"}}]}}"#,
            root.display()
        )
    };
    private(&source, &list("one"));
    let mut adapter: AdapterFile = serde_json::from_value(json!({
        "program": "a", "profile": "p", "mcp_servers": source
    }))
    .unwrap();
    let to = dir.path().join("run");
    let harness = "h".to_string();
    let lists = Lists::copy(&release, &to, std::iter::once((&harness, &mut adapter))).unwrap();
    let copy = adapter.mcp_servers.unwrap();
    let read = || std::fs::read_to_string(&copy).unwrap();
    assert!(read().contains("/r1/bin/one"), "{}", read());
    assert_eq!(copy.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    point(&root, "r2");
    private(&source, &list("two"));
    lists.refresh(&release).unwrap();
    assert!(read().contains("/r1/bin/two"), "{}", read());
    assert_eq!(std::fs::read_to_string(&source).unwrap(), list("two"));
    // One that cannot be read changes nothing, and is said.
    private(&source, "{");
    assert!(lists.refresh(&release).is_err());
    assert!(read().contains("/r1/bin/two"));
}

/// What a check is of moves with every file a start would read, by content
/// and by custody, and with the harness the conversation is on.
#[test]
fn any_change_of_a_source_is_another_check() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    for name in ["mcp.json", "secret", "seed", "identity", "a"] {
        private(&at(name), "1");
    }
    private(
        &at("entry.json"),
        &json!({
            "dir": at("entry"), "flag_store": at("flag"), "telegram": "t", "status": "s",
            "ready_file": at("ready"), "human": "1", "being": "b", "embodiment": "e",
            "adapter": { "program": at("a"), "profile": "p", "mcp_servers": at("mcp.json") },
            "relay_secret": at("secret"), "standing_identity": at("identity"),
            "conversation": { "id": "1:2", "name": "n", "harness": "h", "seed_file": at("seed") },
        })
        .to_string(),
    );
    let now = |harness: &str| Sources::now(&at("entry.json"), Some(harness.into()));
    let mut was = now("h");
    assert_eq!(was, now("h"));
    assert_ne!(was, now("other"));
    for name in ["mcp.json", "secret", "seed", "identity", "a", "entry.json"] {
        let file = at(name);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_ne!(was, now("h"), "the mode of {name}");
        was = now("h");
        let link = at("moved");
        std::fs::rename(&file, &link).unwrap();
        std::os::unix::fs::symlink(&link, &file).unwrap();
        assert_ne!(was, now("h"), "{name} is a link now");
        std::fs::rename(&link, &file).unwrap();
        was = now("h");
        let text = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_ne!(was, now("h"), "{name} is gone");
        std::fs::write(&file, text).unwrap();
        was = now("h");
    }
}

/// The seed is a dependency only until the first session.
#[test]
fn a_missing_seed_is_a_problem_only_before_the_first_session() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let entry = at("entry.json");
    std::fs::create_dir_all(at("entry")).unwrap();
    private(
        &entry,
        &json!({
            "dir": at("entry"), "flag_store": at("flag"), "telegram": "t", "status": "s",
            "ready_file": at("ready"), "human": "1", "being": "b", "embodiment": "e",
            "adapter": { "program": "/bin/true", "profile": "p" },
            "conversation": { "id": "1:2", "name": "n", "harness": "h", "seed_file": at("none") },
        })
        .to_string(),
    );
    let problems = check(&entry, None);
    assert!(
        problems.len() == 1 && problems[0].contains("seed"),
        "{problems:?}"
    );
    let config = load(&entry, None).unwrap();
    let store = daimon_core::Store::open(&config.dir.join("core.sqlite")).unwrap();
    let mut core = Core::open(store, crate::core_config(&config), Timestamp::now()).unwrap();
    crate::prepare(&mut core, &config, None).unwrap();
    drop(core);
    assert_eq!(check(&entry, None), Vec::<String>::new());
}
