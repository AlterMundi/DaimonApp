use super::*;

/// The link leads to what the door keeps, and what is not there or not
/// understood says nothing.
#[test]
fn the_voice_is_the_one_that_the_door_keeps() {
    let (door, entry) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let kept = door.path().join("voice.json");
    assert_eq!(now(entry.path()), None, "no link");
    std::os::unix::fs::symlink(&kept, entry.path().join(FILE)).unwrap();
    assert_eq!(now(entry.path()), None, "it leads nowhere");
    let says = |text: &str| {
        std::fs::write(&kept, text).unwrap();
        now(entry.path())
    };
    let one = |called: Option<&str>, by: Option<&str>| {
        Some(SpokenVoice {
            called: called.map(str::to_owned),
            by: by.map(str::to_owned),
            at: Timestamp(7000),
        })
    };
    assert_eq!(
        says(r#"{"voice": "coral", "called": "Coral", "by": "The tablet", "at": 7}"#),
        one(Some("Coral"), Some("The tablet"))
    );
    assert_eq!(
        says(r#"{"voice": "", "called": "", "by": "", "at": 7}"#),
        one(None, None)
    );
    for text in ["", "{}", r#"{"called": "Coral", "by": "", "at": -1}"#] {
        assert_eq!(says(text), None, "{text}");
    }
    std::fs::remove_file(&kept).unwrap();
    std::fs::create_dir(&kept).unwrap();
    assert_eq!(now(entry.path()), None);
}
