use super::*;

fn sounds(folder: &Path, most: u64) -> Sounds {
    let (folder, days) = (folder.join("sounds"), 30);
    Sounds { folder, days, most }
}

/// The sounds that are there with their receipt, by their first byte.
fn there(of: &Sounds) -> Vec<u8> {
    let all = of.all().unwrap().into_iter();
    let mut all: Vec<_> = all
        .map(|one| std::fs::read(of.folder.join(one.sound)).unwrap()[0])
        .collect();
    all.sort_unstable();
    all
}

/// Makes one older, by its first byte.
fn age(of: &Sounds, name: u8, days: u64) -> PathBuf {
    let all = of.all().unwrap().into_iter();
    let mut its = all.filter(|one| std::fs::read(of.folder.join(&one.sound)).unwrap()[0] == name);
    let path = its.next().unwrap().receipt;
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    let then = SystemTime::now() - Duration::from_secs(days * 86_400);
    file.set_modified(then).unwrap();
    path
}

#[test]
fn one_stays_for_its_time_and_one_that_was_chosen_stays() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let of = sounds(dir.path(), 1 << 20);
    let source = json!({"id": "o", "conversation": "1:2"});
    for name in 1..4 {
        of.keep(&source, "audio/ogg", &[name; 100]).unwrap();
    }
    assert_eq!(there(&of), [1, 2, 3]);
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&of.folder), 0o700);
    let first = age(&of, 1, 31);
    let receipt: Value = serde_json::from_slice(&std::fs::read(&first).unwrap()).unwrap();
    assert_eq!(
        (&receipt["source"], &receipt["speaker"]),
        (&source, &json!("human"))
    );
    assert_eq!(mode(&first), 0o600);
    std::fs::write(age(&of, 2, 31).with_extension("kept"), "").unwrap();
    of.keep(&source, "audio/ogg", &[4; 100]).unwrap();
    assert_eq!(there(&of), [2, 3, 4]);
    // the same sound said twice has two receipts and is there until the last goes
    of.keep(&json!({"id": "p"}), "audio/ogg", &[4; 100])
        .unwrap();
    assert_eq!(there(&of), [2, 3, 4, 4]);
    age(&of, 4, 31);
    of.keep(&source, "audio/ogg", &[5; 100]).unwrap();
    assert_eq!(there(&of), [2, 3, 4, 5]);
    // all went in their time
    assert!(!of.folder.join("early.json").exists());
}

#[test]
fn a_sound_of_two_receipts_counts_once_and_stays_with_one_that_was_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let of = sounds(dir.path(), 30_000);
    for id in ["a", "b", "c"] {
        of.keep(&json!({"id": id}), "audio/wav", &[1; 12_000])
            .unwrap();
    }
    of.keep(&json!({}), "audio/wav", &[2; 12_000]).unwrap();
    assert_eq!(there(&of), [1, 1, 1, 2]);
    std::fs::write(age(&of, 1, 31).with_extension("kept"), "").unwrap();
    for name in [3, 4] {
        of.keep(&json!({}), "audio/wav", &[name; 12_000]).unwrap();
    }
    assert_eq!(there(&of), [1, 4]);
}

#[test]
fn the_oldest_make_room_and_what_does_not_fit_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let of = sounds(dir.path(), 30_000);
    for name in 1..3 {
        of.keep(&json!({}), "audio/wav", &[name; 12_000]).unwrap();
    }
    age(&of, 1, 1);
    let first = of.all().unwrap().into_iter().map(|one| one.at).min();
    let first = first.unwrap().duration_since(UNIX_EPOCH).unwrap().as_secs();
    of.keep(&json!({}), "audio/wav", &[3; 12_000]).unwrap();
    assert_eq!(there(&of), [2, 3]);
    let early = std::fs::read(of.folder.join("early.json")).unwrap();
    let early: Value = serde_json::from_slice(&early).unwrap();
    assert_eq!(early, json!({"gone": 1, "whole_after": first}));
    // one that would not fit though all the others went takes none of them
    std::fs::write(age(&of, 2, 2).with_extension("kept"), "").unwrap();
    assert!(of.keep(&json!({}), "audio/wav", &vec![4; 24_000]).is_err());
    assert_eq!(there(&of), [2, 3]);
    let still = std::fs::read(of.folder.join("early.json")).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&still).unwrap(), early);
    for name in [2, 3] {
        std::fs::write(age(&of, name, 2).with_extension("kept"), "").unwrap();
    }
    assert!(of.keep(&json!({}), "audio/wav", &[4; 12_000]).is_err());
    assert_eq!(there(&of), [2, 3]);
    assert!(of.folder.join("full").exists());
    of.keep(&json!({}), "audio/wav", &[5; 100]).unwrap();
    assert!(!of.folder.join("full").exists());
}

/// An app that did not hear the answer says it again: it is the one that there
/// is, also after its time was counted from the first, and one whose keeping was
/// cut is made whole.
#[test]
fn the_same_one_again_takes_no_room() {
    let dir = tempfile::tempdir().unwrap();
    let of = sounds(dir.path(), 1 << 20);
    let source = json!({"id": "o", "conversation": "1:2"});
    of.keep(&source, "audio/ogg", &[1; 100]).unwrap();
    let was = of.all().unwrap().remove(0);
    std::fs::write(dir.path().join("sounds/other"), "").unwrap();
    for _ in 0..3 {
        // in another second, when its receipt would say another time
        age(&of, 1, 1);
        of.keep(&source, "audio/ogg", &[1; 100]).unwrap();
    }
    let all = of.all().unwrap();
    assert_eq!((all.len(), &all[0].receipt), (1, &was.receipt));
    assert!(
        of.folder.join("other").exists(),
        "it was not looked for room"
    );
    std::fs::remove_file(&was.receipt).unwrap();
    of.keep(&source, "audio/ogg", &[1; 100]).unwrap();
    assert_eq!(there(&of), [1]);
    std::fs::remove_file(of.folder.join(&was.sound)).unwrap();
    of.keep(&source, "audio/ogg", &[1; 100]).unwrap();
    assert_eq!(there(&of), [1]);
}
