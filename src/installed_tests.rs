use std::os::unix::fs::PermissionsExt as _;

use super::*;

/// A folder of releases whose serving one says this of all.
fn releases(says: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join("core-now/scripts/topic");
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(at.join("daimon-release"), says).unwrap();
    std::os::unix::fs::symlink("core-now", dir.path().join("current")).unwrap();
    dir
}

fn of(says: &str, within: u64) -> GlobalStop {
    GlobalStop::of(releases(says).path(), Duration::from_millis(within))
}

#[test]
fn it_is_on_only_where_every_release_is_known_to_read_a_pause() {
    let none = || GlobalStop::Kept {
        unread: Vec::new(),
        unknown: Vec::new(),
    };
    assert_eq!(GlobalStop::asked(None), GlobalStop::Off);
    let all = r#"import sys; assert sys.argv[1:] == ["reads-pause"]
print('{"do_not_read": [], "not_known": []}')"#;
    assert_eq!(of(all, 20_000), GlobalStop::On);
    let one = r#"print('{"do_not_read": ["core-old"], "not_known": ["core-mute"]}')"#;
    let kept = GlobalStop::Kept {
        unread: vec!["core-old".into()],
        unknown: vec!["core-mute".into()],
    };
    assert_eq!(of(one, 20_000), kept);
    // One that fails, that says something else, that is not there.
    assert_eq!(of("raise SystemExit(1)", 20_000), none());
    let badly = format!("{all}\nraise SystemExit(1)");
    assert_eq!(of(&badly, 20_000), none());
    assert_eq!(of("print('usage')", 20_000), none());
    let nowhere = Path::new("/nonexistent");
    assert_eq!(GlobalStop::asked(Some(nowhere)), none());
}

#[test]
fn a_check_that_does_not_end_is_ended_and_leaves_it_off() {
    let says = r#"import os, pathlib, subprocess, time
child = subprocess.Popen(["sleep", "600"])
at = pathlib.Path(os.environ["DAIMON_CORE_RELEASES"])
(at / "pids.new").write_text(f"{os.getpid()} {child.pid}")
(at / "pids.new").rename(at / "pids")
time.sleep(600)"#;
    let dir = releases(says);
    let began = Instant::now();
    let kept = GlobalStop::of(dir.path(), Duration::from_secs(3));
    assert!(began.elapsed() < Duration::from_secs(60));
    let none = GlobalStop::Kept {
        unread: Vec::new(),
        unknown: Vec::new(),
    };
    assert_eq!(kept, none);
    let pids = std::fs::read_to_string(dir.path().join("pids")).unwrap();
    let goes_on = |pid: &str| {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"));
        stat.is_ok_and(|s| !s.contains(") Z "))
    };
    let by = Instant::now() + Duration::from_secs(20);
    while pids.split(' ').any(goes_on) {
        assert!(Instant::now() < by, "it goes on");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_program_says_of_itself_whether_it_reads_a_pause() {
    let dir = tempfile::tempdir().unwrap();
    let program = |release: &str, name: &str, says: &str| {
        let bin = dir.path().join(release).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let at = bin.join(name);
        std::fs::write(&at, format!("#!/bin/sh\n{says}\n")).unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
        at
    };
    let state = |n: u8| format!(r#"echo '{{"ok": false, "state": {n}}}'; exit 1"#);
    let ask = |at: PathBuf| by_itself(&at, Duration::from_secs(5));
    let entry = "daimon-entry";
    let named = |name: &str| Some(name.to_string());
    let new = program("core-new", entry, &state(2));
    assert_eq!(ask(new), Runs::Reads);
    let old = program("core-old", entry, &state(1));
    assert_eq!(ask(old), Runs::Unread("core-old".into()));
    let mute = program("core-mute", entry, "exit 2");
    assert_eq!(ask(mute), Runs::Unknown(named("core-mute")));
    let stuck = program("core-stuck", entry, "sleep 600");
    let slow = by_itself(&stuck, Duration::from_millis(300));
    assert_eq!(slow, Runs::Unknown(named("core-stuck")));
    // Any other program is not run.
    let other = program(
        "core-x",
        "other",
        &format!("touch {}", dir.path().join("ran").display()),
    );
    assert_eq!(ask(other), Runs::Unknown(named("core-x")));
    assert!(!dir.path().join("ran").exists());
    assert_eq!(Asked::default().of(None), Runs::Unknown(None));
}
