use std::os::unix::fs::PermissionsExt as _;

use super::*;

const SECRET: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
/// As the dashboard works it out (`HomeAuth.authority`).
const AUTHORITY: &str = "6d60e8385be660614df7a6ea17bb5559dbef276e9378aec159c7dba75c340daf";

fn grants(dir: &tempfile::TempDir) -> Grants {
    Grants {
        folder: dir.path().into(),
        origin: "https://h.example".into(),
        binding: "https://h.example/x:app:human:1".into(),
        human_ref: "human:1".into(),
        permits: crate::permits::tests::says(&beside(dir), &crate::permits::tests::ALL, true),
    }
}

/// Where its Home says what it may: not among the grants.
fn beside(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("home");
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// As the dashboard writes it (`Devices.decide`).
fn grant(expires: i64) -> Value {
    json!({"schema": "telecodex.companion-grant/v1", "kind": "app", "scope": "interaction_only",
        "label": "A phone", "device": "phone", "human": 100, "authority": AUTHORITY,
        "made": 1, "expires": expires, "csrf": SECRET})
}

fn keep(dir: &tempfile::TempDir, grant: &Value) -> PathBuf {
    let path = dir.path().join(format!("{}.json", sha256(SECRET)));
    std::fs::write(&path, grant.to_string()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    path
}

#[test]
fn a_device_that_the_person_accepted_is_theirs_until_they_take_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let grants = grants(&dir);
    let says = format!("Companion {SECRET}");
    assert_eq!(grants.device(100, &says), Err(Unknown::Nobody));
    let path = keep(&dir, &grant(now() + LIFE));
    let device = grants.device(100, &says).unwrap();
    assert_eq!(device.id, sha256(SECRET));
    assert_eq!(
        device.person,
        sha256(format!("daimonapp-person:{AUTHORITY}"))
    );
    for wrong in [
        SECRET.to_owned(),
        format!("Bearer {SECRET}"),
        format!("Companion {SECRET}x"),
        "Companion ../../etc".to_owned(),
    ] {
        assert_eq!(grants.device(100, &wrong), Err(Unknown::Nobody), "{wrong}");
    }
    assert_eq!(grants.device(200, &says), Err(Unknown::Nobody));
    std::fs::remove_file(path).unwrap();
    assert_eq!(grants.device(100, &says), Err(Unknown::Nobody));
}

#[test]
fn a_grant_that_is_not_as_the_dashboard_writes_it_gives_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let grants = grants(&dir);
    let says = format!("Companion {SECRET}");
    for (name, value) in [
        ("kind", json!(null)),
        ("scope", json!("monitor_readonly")),
        ("authority", json!("0".repeat(64))),
        ("device", json!("fridge")),
        ("csrf", json!("short")),
        ("human", json!("100")),
        ("expires", json!("never")),
    ] {
        let mut one = grant(now() + LIFE);
        one[name] = value;
        keep(&dir, &one);
        assert_eq!(grants.device(100, &says), Err(Unknown::Nobody), "{name}");
    }
    // one that others can read, and a link
    let path = keep(&dir, &grant(now() + LIFE));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(grants.device(100, &says), Err(Unknown::Nobody));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(grants.device(100, &says).is_ok());
    std::fs::rename(&path, dir.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(dir.path().join("moved"), &path).unwrap();
    assert_eq!(grants.device(100, &says), Err(Unknown::Nobody));
}

#[test]
fn that_it_is_used_is_written_once_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let grants = grants(&dir);
    let says = format!("Companion {SECRET}");
    let of = |path: &Path| expires(&read(path).unwrap());
    // one that was not used for longer than its life goes on, as in the dashboard
    let path = keep(&dir, &grant(5));
    // while somebody changes them it is written later
    let lock = File::create(dir.path().join("owner-mutation.lock")).unwrap();
    lock.lock().unwrap();
    assert!(grants.device(100, &says).is_ok());
    assert_eq!(of(&path), 5);
    // also of a program that another test starts just now, which has it until it runs
    lock.unlock().unwrap();
    assert!(grants.device(100, &says).is_ok());
    let first = of(&path);
    assert!(first >= now() + LIFE - 5);
    let almost = first - 3600;
    keep(&dir, &grant(almost));
    assert!(grants.device(100, &says).is_ok());
    assert_eq!(of(&path), almost);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// The same device, before and after its person loses something: nothing is asked
/// of them again when it comes back.
#[test]
fn a_device_may_what_its_person_may_at_each_moment() {
    use crate::permits::tests::{ALL, says};
    let dir = tempfile::tempdir().unwrap();
    let grants = grants(&dir);
    let path = keep(&dir, &grant(now() + LIFE));
    let whose = format!("Companion {SECRET}");
    let may = || {
        grants
            .device(100, &whose)
            .map(|d| (d.may.files, d.may.alerts, d.may.topics))
    };
    assert_eq!(may(), Ok((true, true, true)));
    says(&beside(&dir), &["enabled", "alerts_access"], true);
    assert_eq!(may(), Ok((false, true, false)));
    for (gives, let_in) in [(&ALL[..], false), (&ALL[1..], true)] {
        says(&beside(&dir), gives, let_in);
        assert_eq!(may(), Err(Unknown::Nobody));
    }
    says(&beside(&dir), &ALL, true);
    assert_eq!(may(), Ok((true, true, true)));
    assert!(path.exists());
}
