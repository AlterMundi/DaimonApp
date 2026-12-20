use super::*;

const AGY_161: &str = "antigravity/cli/1.6.1 (aidev_client; os_type=linux; arch=amd64; cl=1048171266; auth_method=consumer)";

/// A stand-in for agy: a script that prints `version` for `--version`, with
/// agy's build stamp and Go build settings among its bytes.
fn fake_agy(dir: &Path, version: &str, padding: usize) -> PathBuf {
    let path = dir.join("agy");
    let mut bytes = format!("#!/bin/sh\necho {version}\nexit 0\n").into_bytes();
    // Things that look like the stamp but are not it come first.
    bytes.extend_from_slice(b"# changelist %d with baseline\n# changelist 7 of nothing\n");
    bytes.resize(bytes.len() + padding, b'#');
    bytes.extend_from_slice(
        b"\npath\tgoogle3/third_party/jetski/cmd/cli/cli\nbuild\tGOARCH=amd64\nbuild\tGOOS=linux\n",
    );
    bytes.extend_from_slice(b"\0changelist 1048171266 with baseline 1048171266 in a mint client\0");
    std::fs::write(&path, bytes).unwrap();
    let mut perm = std::fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
    std::fs::set_permissions(&path, perm).unwrap();
    path
}

#[test]
fn the_header_is_written_as_agy_writes_it() {
    let b = Build {
        version: "1.6.1".into(),
        changelist: "1048171266".into(),
        os: "linux".into(),
        arch: "amd64".into(),
    };
    assert_eq!(b.user_agent(), AGY_161);
}

#[test]
fn versions() {
    assert_eq!(parse_version("1.6.1\n").unwrap(), "1.6.1");
    assert_eq!(parse_version("v1.7.0\nmore").unwrap(), "1.7.0");
    assert!(parse_version("").is_err());
    assert!(parse_version("agy 1.6.1").is_err());
    assert!(parse_version("1.6.1 (x)").is_err());
}

#[test]
fn the_installed_agy_gives_the_header() {
    let d = tempfile::tempdir().unwrap();
    // The stamp crosses the boundary of the first 4 MiB piece read.
    let agy = fake_agy(d.path(), "1.6.1", 4 * 1024 * 1024 - 120);
    let stamp = scan(&agy).unwrap();
    assert_eq!(stamp.changelist.as_deref(), Some("1048171266"));
    assert_eq!(stamp.os.as_deref(), Some("linux"));
    assert_eq!(stamp.arch.as_deref(), Some("amd64"));
    assert_eq!(derive(&agy).unwrap(), AGY_161);
    // An update of agy changes the header with no change here.
    let newer = tempfile::tempdir().unwrap();
    let agy = fake_agy(newer.path(), "1.7.0", 10);
    assert!(derive(&agy).unwrap().starts_with("antigravity/cli/1.7.0 ("));
}

#[test]
fn agy_is_found_given_on_path_or_in_home() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let bin = d.path().join("bin");
    std::fs::create_dir_all(home.join(".local/bin")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    assert_eq!(find_agy(None, Some(bin.to_str().unwrap()), &home), None);
    let in_home = fake_agy(&home.join(".local/bin"), "1.6.1", 0);
    assert_eq!(
        find_agy(None, Some(bin.to_str().unwrap()), &home),
        Some(in_home)
    );
    let on_path = fake_agy(&bin, "1.6.1", 0);
    assert_eq!(
        find_agy(None, Some(bin.to_str().unwrap()), &home),
        Some(on_path)
    );
    let given = Path::new("/elsewhere/agy");
    assert_eq!(
        find_agy(Some(given), None, &home),
        Some(given.to_path_buf())
    );
}

#[test]
fn the_owner_s_header_wins_and_no_agy_falls_back_with_the_reason() {
    let d = tempfile::tempdir().unwrap();
    let agy = fake_agy(d.path(), "1.6.1", 0);
    assert_eq!(
        resolve(Some("mine/1"), Some(&agy), None, d.path()),
        ("mine/1".into(), None)
    );
    assert_eq!(
        resolve(None, Some(&agy), None, d.path()),
        (AGY_161.into(), None)
    );
    assert_eq!(resolve(Some("  "), Some(&agy), None, d.path()).0, AGY_161);
    let empty = tempfile::tempdir().unwrap();
    let (ua, why) = resolve(None, None, Some(""), empty.path());
    assert_eq!(ua, BARE);
    assert!(why.unwrap().contains("no agy"));
    let stampless = empty.path().join("agy");
    std::fs::write(&stampless, "#!/bin/sh\necho 1.6.1\n").unwrap();
    let mut perm = std::fs::metadata(&stampless).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
    std::fs::set_permissions(&stampless, perm).unwrap();
    let (ua, why) = resolve(None, Some(&stampless), None, empty.path());
    assert_eq!(ua, BARE);
    assert!(why.unwrap().contains("no build stamp"));
}

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    let mut perm = std::fs::metadata(&path).unwrap().permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o755);
    std::fs::set_permissions(&path, perm).unwrap();
    path
}

/// #1796 review: a descendant of agy that keeps its output open does not
/// hold the relay. agy printed its version and exited: the version is used.
#[test]
fn a_descendant_holding_the_output_does_not_hold_the_relay() {
    let d = tempfile::tempdir().unwrap();
    let agy = script(d.path(), "agy", "echo 1.6.1\nsleep 30 &\nexit 0");
    let t = Instant::now();
    assert_eq!(
        version_within(&agy, Duration::from_secs(10)).unwrap(),
        "1.6.1"
    );
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
}

/// Neither agy nor what it started answers: the limit bounds the whole,
/// reading included.
#[test]
fn a_silent_agy_is_bounded_by_the_limit() {
    let d = tempfile::tempdir().unwrap();
    for (name, body) in [("silent", "sleep 30"), ("holder", "(sleep 30) &\nsleep 30")] {
        let agy = script(d.path(), name, body);
        let t = Instant::now();
        let e = version_within(&agy, Duration::from_millis(800)).unwrap_err();
        assert!(e.contains("did not answer"), "{e}");
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "{name}: {:?}",
            t.elapsed()
        );
    }
}

/// Round 10: what `agy --version` prints is kept only up to a bound, however
/// much it prints; the rest is drained, so agy is not blocked and exits.
#[test]
fn the_version_output_kept_is_bounded() {
    let kept = std::sync::Mutex::new(Vec::new());
    let mut flood = std::io::Read::take(std::io::repeat(b'x'), 64 * 1024 * 1024);
    keep_first(&mut flood, &kept, MAX_VERSION_BYTES);
    assert_eq!(kept.lock().unwrap().len(), MAX_VERSION_BYTES);
    let d = tempfile::tempdir().unwrap();
    let agy = script(
        d.path(),
        "agy",
        "echo 1.6.1\nhead -c 16777216 /dev/zero\nexit 0",
    );
    let t = Instant::now();
    assert_eq!(
        version_within(&agy, Duration::from_secs(10)).unwrap(),
        "1.6.1"
    );
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}
