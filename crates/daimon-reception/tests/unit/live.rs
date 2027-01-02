use daimon_client::live::{Dictating, DictationEnded};
use serde_json::{Value, json};

use super::*;

const PHONE: Source<'_> = Source {
    id: "a",
    device: "phone",
};

fn said(boot: &str, revision: u64, ended: Option<How>) -> Write {
    Write {
        id: "one".into(),
        boot: boot.into(),
        revision,
        state: State::Dictating(Dictating {
            opened_ago_ms: 2_000,
            ended: ended.map(|how| DictationEnded {
                how,
                closed_ago_ms: 500,
                original: (how == How::Sent).then(|| OriginalId("m".into())),
            }),
        }),
    }
}

fn so(lives: &Lives, now: u64) -> Vec<Item> {
    lives.read(&["dictating".into()], now).live
}

/// It ends by itself, also when who said it is gone, and only what is newer of the
/// same one is taken.
#[test]
fn it_is_so_for_some_seconds_and_only_the_newest_counts() {
    let lives = Lives::new();
    assert_eq!(lives.say(PHONE, said("b", 2, None), 100_000), Ok(None));
    let first = so(&lives, 100_000).remove(0);
    assert_eq!((first.opened_at, first.until), (98_000, 115_000));
    assert_eq!(
        (first.device.as_str(), first.ended.clone()),
        ("phone", None)
    );
    for old in [1, 2] {
        let no = lives.say(PHONE, said("b", old, None), 101_000);
        assert_eq!(no, Err(Not::Old));
    }
    // said again it lasts more, and when it was opened is the same
    lives.say(PHONE, said("b", 3, None), 110_000).unwrap();
    let again = so(&lives, 110_000).remove(0);
    assert_eq!((again.opened_at, again.until), (98_000, 125_000));
    assert!(so(&lives, 124_999).len() == 1 && so(&lives, 125_000).is_empty());
    // another run of the app begins again
    lives.say(PHONE, said("b", 9, None), 200_000).unwrap();
    lives.say(PHONE, said("c", 1, None), 201_000).unwrap();
    assert_eq!(so(&lives, 201_000)[0].boot, "c");
}

/// Two at once are two, and one does not change the other.
#[test]
fn each_device_says_its_own() {
    let lives = Lives::new();
    let other = Source {
        id: "b",
        device: "desktop",
    };
    lives.say(PHONE, said("b", 1, None), 1_000_000).unwrap();
    lives.say(other, said("b", 1, None), 1_000_000).unwrap();
    let kept = said("b", 2, Some(How::Kept));
    lives.say(other, kept, 1_001_000).unwrap();
    let all = so(&lives, 1_001_000);
    let open: Vec<_> = (all.iter())
        .map(|i| (i.device.as_str(), i.ended.is_none()))
        .collect();
    assert_eq!(open, [("phone", true), ("computer", false)]);
}

/// The end is read for a minute, and another from when its words came.
#[test]
fn the_end_waits_for_its_words() {
    let lives = Lives::new();
    lives.say(PHONE, said("b", 1, None), 1_000_000).unwrap();
    let went = lives.say(PHONE, said("b", 2, Some(How::Sent)), 1_005_000);
    assert_eq!(went, Ok(Some(OriginalId("m".into()))));
    let end = so(&lives, 1_005_000).remove(0);
    assert_eq!(end.until, 1_065_000);
    let ended = end.ended.unwrap();
    assert_eq!((ended.closed_at, ended.text), (1_004_500, None));
    // nothing is said after its end
    let late = lives.say(PHONE, said("b", 3, None), 1_006_000);
    assert_eq!(late, Err(Not::Old));
    lives.has_words("a", "one", "other", "No".into(), 1_010_000);
    for words in ["Hola", "Chau"] {
        lives.has_words("a", "one", "b", words.into(), 1_010_000);
    }
    let end = so(&lives, 1_010_000).remove(0);
    assert_eq!((end.revision, end.until), (3, 1_070_000));
    assert_eq!(end.ended.unwrap().text.as_deref(), Some("Hola"));
    assert!(so(&lives, 1_070_000).is_empty());
}

/// Nobody waits for words that do not come: a recording that went with other things says so.
#[test]
fn an_end_without_words_says_it() {
    let lives = Lives::new();
    for (n, how, text) in [
        (1, How::Sent, Some("")),
        (2, How::Kept, None),
        (3, How::Discarded, None),
    ] {
        let mut one = said("b", 1, Some(how));
        let State::Dictating(it) = &mut one.state;
        it.ended.as_mut().unwrap().original = None;
        let now = n * 1_000_000;
        assert_eq!(lives.say(PHONE, one, now), Ok(None));
        let ended = so(&lives, now).remove(0).ended.unwrap();
        assert_eq!(ended.text.as_deref(), text, "{how:?}");
    }
}

#[test]
fn nobody_says_too_much() {
    let lives = Lives::new();
    for n in 1..=4 {
        lives.say(PHONE, said("b", n, None), 1_000_000).unwrap();
    }
    let no = lives.say(PHONE, said("b", 5, None), 1_000_999);
    assert_eq!(no, Err(Not::Much));
    lives.say(PHONE, said("b", 5, None), 1_001_000).unwrap();
    for n in 1..=OF_ONE {
        let mut one = said("b", 1, None);
        one.id = n.to_string();
        let taken = lives.say(PHONE, one, 1_001_000);
        assert_eq!(taken.is_ok(), n < OF_ONE, "{n}");
    }
    let mut long = said("b", 1, None);
    long.id = "x".repeat(NAME + 1);
    assert_eq!(lives.say(PHONE, long, 1_001_000), Err(Not::Wrong));
}

async fn line(from: &mut BufReader<UnixStream>) -> Value {
    let mut line = String::new();
    let read = from.read_line(&mut line);
    tokio::time::timeout(Duration::from_secs(20), read)
        .await
        .unwrap()
        .unwrap();
    serde_json::from_str(&line).unwrap()
}

/// A module is told all that is so, at once and at each change, also that it ended by
/// itself; of a kind that is not its own it is told nothing.
#[tokio::test]
async fn a_module_follows_what_is_so() {
    let dir = tempfile::tempdir().unwrap();
    let at = dir.path().join(SOCKET);
    // of a door that ended
    drop(std::os::unix::net::UnixListener::bind(&at).unwrap());
    let lives = Lives::new();
    lives.serve(dir.path()).unwrap();
    let mode = std::fs::metadata(&at).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let asks = async |what: &str| {
        let mut module = BufReader::new(UnixStream::connect(&at).await.unwrap());
        let asked = format!("{what}\n");
        module.get_mut().write_all(asked.as_bytes()).await.unwrap();
        module
    };
    for no in [r#"{"read": ["other"]}"#, r#"{"read": []}"#, "no"] {
        assert!(line(&mut asks(no).await).await["error"].is_string(), "{no}");
    }
    let mut module = asks(r#"{"read": ["dictating"]}"#).await;
    assert_eq!(line(&mut module).await["live"], json!([]));
    lives.say(PHONE, said("b", 1, None), now()).unwrap();
    assert_eq!(line(&mut module).await["live"][0]["ended"], Value::Null);
    lives
        .say(PHONE, said("b", 2, Some(How::Discarded)), now())
        .unwrap();
    let end = line(&mut module).await;
    assert_eq!(end["live"][0]["ended"]["how"], "discarded");
    // one that is about to end by itself
    let mut one = said("b", 1, None);
    one.id = "two".into();
    lives.say(PHONE, one, now() - LASTS_MS + 300).unwrap();
    assert_eq!(line(&mut module).await["live"].as_array().unwrap().len(), 2);
    assert_eq!(line(&mut module).await["live"].as_array().unwrap().len(), 1);
}
