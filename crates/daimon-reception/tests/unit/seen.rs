use std::time::Duration;

use super::*;
use crate::grants::now;

const ONE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TWO: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn set(path: &Path, ago: u64) {
    let when = SystemTime::now() - Duration::from_secs(ago);
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(when)
        .unwrap();
}

#[test]
fn it_says_who_still_goes_by_the_web() {
    let (dir, state) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let grants = Grants {
        folder: dir.path().into(),
        settings: crate::permits::tests::says(&home, &crate::permits::tests::ALL, true),
    };
    let authority = grants.now(100).unwrap();
    grants
        .accept(&authority, ONE, "The phone", "phone", None)
        .unwrap();
    grants
        .accept(&authority, TWO, "The laptop", "desktop", None)
        .unwrap();
    let by = || {
        let mut all: Vec<(String, String)> = devices(&grants, 100, state.path())
            .unwrap()
            .iter()
            .map(|one| {
                let text = |name: &str| one[name].as_str().unwrap().to_owned();
                (text("label"), text("by"))
            })
            .collect();
        all.sort();
        all
    };
    let is = |laptop: &str, phone: &str| {
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        vec![pair("The laptop", laptop), pair("The phone", phone)]
    };
    assert_eq!(by(), is("web", "web"));
    let seen = Seen::new(state.path());
    seen.came(ONE);
    assert_eq!(by(), is("web", "door"));
    // one that went back to the web is used after the last time that it came
    let path = state.path().join("seen").join(ONE);
    set(&path, 3 * 3_600);
    assert_eq!(by(), is("web", "web"));
    seen.came(ONE);
    assert_eq!(by(), is("web", "door"));
    // it is not written each time, and what is of nobody any more is not kept
    set(&path, 1_800);
    let old = state.path().join("seen/old");
    File::create(&old).unwrap();
    set(&old, LIFE.unsigned_abs() + 60);
    seen.came(ONE);
    assert!(now() - seen.when(ONE).unwrap() >= 1_800 && old.exists());
    seen.came(TWO);
    assert!(!old.exists());
    assert_eq!(by(), is("door", "door"));
}
